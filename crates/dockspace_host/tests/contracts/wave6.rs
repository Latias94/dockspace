use super::{CHILD, bounds, item, key, model};
use dockspace::*;
use dockspace_host::{actions::*, focus::*, menus::*, windows::*};

fn solve_in(core: &Dockspace, surface: SurfaceId, direction: LayoutDirection) -> SurfaceLayout {
    core.solve(surface, bounds(), direction, &DefaultMetrics)
        .unwrap()
}

#[test]
fn pin_actions_and_close_candidates_respect_pinning_and_lock() {
    let mut core = model();
    let tabs = core.item_location(item(1)).unwrap().node;

    assert!(DockAction::PinTab(tabs, key(1)).eligible(&core, None));
    assert!(!DockAction::UnpinTab(tabs, key(1)).eligible(&core, None));

    core.pin_tab(tabs, key(1)).unwrap();
    core.pin_tab(tabs, key(2)).unwrap();

    assert!(!DockAction::PinTab(tabs, key(1)).eligible(&core, None));
    assert!(DockAction::UnpinTab(tabs, key(1)).eligible(&core, None));
    assert!(!DockAction::CloseTab(tabs, key(1)).eligible(&core, None));

    // Batch close candidates skip pinned tabs in All, Others, and RightOf (both LTR & RTL).
    assert_eq!(
        TabCloseCandidates::capture(&core, tabs, TabSelection::All, LayoutDirection::Ltr).keys,
        vec![key(3), key(4), key(5)]
    );
    assert_eq!(
        TabCloseCandidates::capture(
            &core,
            tabs,
            TabSelection::Others(key(3)),
            LayoutDirection::Ltr
        )
        .keys,
        vec![key(4), key(5)]
    );
    // In RTL, physical right of key(3) is indices < 2, which are pinned [key(1), key(2)] -> none closable!
    assert!(!TabCloseCandidates::any(
        &core,
        tabs,
        TabSelection::RightOf(key(3)),
        LayoutDirection::Rtl
    ));
    assert!(TabCloseCandidates::any(
        &core,
        tabs,
        TabSelection::RightOf(key(3)),
        LayoutDirection::Ltr
    ));

    // Locking policy disables both pin and unpin.
    core.policy_mut().locked = true;
    assert!(!DockAction::PinTab(tabs, key(3)).eligible(&core, None));
    assert!(!DockAction::UnpinTab(tabs, key(1)).eligible(&core, None));
}

struct StrictPolicy;
impl MenuHostPolicy for StrictPolicy {
    fn can_pop_out(&self, core: &Dockspace, surface: SurfaceId, source: DragSource) -> bool {
        pop_out_leaves_open_item(core, surface, source)
    }
    fn has_panel_custom_actions(&self, _item: ItemId) -> bool {
        false
    }
}

#[test]
fn menus_enforce_section_order_pin_placement_rtl_drawer_styles_and_policies() {
    let left_root = RootId::const_new::<10>();
    let fl_id = FloatingId::const_new::<20>();
    let fl_root = RootId::const_new::<21>();
    let fl_multi_id = FloatingId::const_new::<22>();
    let fl_multi_root = RootId::const_new::<23>();
    let bare_fl_id = FloatingId::const_new::<24>();
    let bare_fl_root = RootId::const_new::<25>();

    let main_surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::tabs([item(1), item(2), item(3)]).with_pinned_count(1),
        ),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(4), item(5)])),
            200.0,
        )
        .with_open(true),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, DockNode::tabs([item(6)])),
        LogicalRect::new(100.0, 100.0, 260.0, 200.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        fl_multi_id,
        DockRoot::new(
            fl_multi_root,
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::tabs([item(7)]), 1.0),
                    (DockNode::tabs([item(8)]), 1.0),
                ],
            )
            .unwrap(),
        ),
        LogicalRect::new(200.0, 140.0, 340.0, 220.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        bare_fl_id,
        DockRoot::new(bare_fl_root, DockNode::pane(item(9))),
        LogicalRect::new(320.0, 180.0, 240.0, 180.0).unwrap(),
    ));
    let child_surface = DockSurface::new(
        CHILD,
        DockRoot::new(RootId::const_new::<30>(), DockNode::tabs([item(10)])),
    );
    let mut core = Dockspace::from_layout(
        DockLayout::new([main_surface, child_surface]).unwrap(),
        DockPolicy::new(),
    )
    .unwrap();

    let solved_ltr = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let solved_rtl = solve_in(&core, MAIN_SURFACE, LayoutDirection::Rtl);
    let main_tabs = core.item_location(item(1)).unwrap().node;
    let drawer_tabs = core.item_location(item(4)).unwrap().node;
    let bare_node = core.item_location(item(9)).unwrap().node;

    // 1. Critical ordering invariant on pinned tab in main strip:
    //    UnpinTab is in Layout; CloseAllTabs is the very last item in Close.
    let pinned_menu = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::TabContext {
            tabs: main_tabs,
            key: key(1),
        },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    assert_eq!(pinned_menu.len(), 4);
    let MenuSection::Layout(layout_items) = &pinned_menu[0] else {
        panic!("expected Layout section first");
    };
    let layout_roles: Vec<_> = layout_items.iter().map(|i| i.role).collect();
    assert_eq!(
        layout_roles,
        vec![
            MenuItemRole::UnpinTab,
            MenuItemRole::SplitRight,
            MenuItemRole::SplitDown,
            MenuItemRole::Zoom,
        ]
    );
    let MenuSection::Window(win_items) = &pinned_menu[1] else {
        panic!("expected Window section second");
    };
    assert_eq!(
        win_items.iter().map(|i| i.role).collect::<Vec<_>>(),
        vec![MenuItemRole::Float, MenuItemRole::PopOut]
    );
    assert_eq!(pinned_menu[2], MenuSection::PanelCustom(item(1)));
    let MenuSection::Close(close_items) = &pinned_menu[3] else {
        panic!("expected Close section last");
    };
    assert_eq!(
        close_items.iter().map(|i| i.role).collect::<Vec<_>>(),
        vec![
            MenuItemRole::Close,
            MenuItemRole::CloseOtherTabs,
            MenuItemRole::CloseTabsToRight,
            MenuItemRole::CloseAllTabs,
        ]
    );
    // Pinned tab cannot close itself, but unpinned tabs [2, 3] are closable.
    assert!(!close_items[0].enabled);
    assert!(close_items[1].enabled);
    assert!(close_items[2].enabled);
    assert!(close_items[3].enabled);

    // 2. RTL flips SplitRight to DropZone::Left and flips CloseTabsToRight.
    let rtl_menu = build_menu(
        &core,
        &solved_rtl,
        MenuTarget::TabContext {
            tabs: main_tabs,
            key: key(2),
        },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    let MenuSection::Layout(rtl_layout) = &rtl_menu[0] else {
        panic!()
    };
    assert_eq!(rtl_layout[0].role, MenuItemRole::PinTab);
    assert_eq!(
        rtl_layout[1].action,
        DockAction::Split(main_tabs, key(2), DropZone::Left)
    );
    let MenuSection::Close(rtl_close) = &rtl_menu[3] else {
        panic!()
    };
    // In RTL, physical right of key(2) is key(1) which is pinned -> disabled!
    assert!(!rtl_close[2].enabled);

    // 3. DrawerMenuStyle::ModeFirst vs CollapseAndModeAfterZoom.
    let mode_first = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::TabContext {
            tabs: drawer_tabs,
            key: key(4),
        },
        MenuOptions {
            drawer_style: DrawerMenuStyle::ModeFirst,
            ..MenuOptions::default()
        },
        &DefaultMenuHostPolicy,
    );
    let MenuSection::Layout(mf_items) = &mode_first[0] else {
        panic!()
    };
    assert_eq!(
        mf_items.iter().map(|i| i.role).collect::<Vec<_>>(),
        vec![
            MenuItemRole::SetDrawerMode {
                side: DockSide::Left,
                target_mode: EdgeDockMode::Island,
            },
            MenuItemRole::PinTab,
            MenuItemRole::SplitRight,
            MenuItemRole::SplitDown,
            MenuItemRole::Zoom,
        ]
    );

    let after_zoom = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::TabContext {
            tabs: drawer_tabs,
            key: key(4),
        },
        MenuOptions {
            drawer_style: DrawerMenuStyle::CollapseAndModeAfterZoom,
            include_pin_action: false,
            disabled_policy: DisabledPolicy::OmitDisabled,
            ..MenuOptions::default()
        },
        &DefaultMenuHostPolicy,
    );
    let MenuSection::Layout(az_items) = &after_zoom[0] else {
        panic!()
    };
    assert_eq!(
        az_items.iter().map(|i| i.role).collect::<Vec<_>>(),
        vec![
            MenuItemRole::SplitRight,
            MenuItemRole::SplitDown,
            MenuItemRole::Zoom,
            MenuItemRole::CollapseDrawer {
                side: DockSide::Left,
                physical_side: DockSide::Left,
            },
            MenuItemRole::SetDrawerMode {
                side: DockSide::Left,
                target_mode: EdgeDockMode::Island,
            },
        ]
    );

    // 4. PanelActions rejects unselected tabs, accepts bare floating pane.
    assert_eq!(
        build_menu(
            &core,
            &solved_ltr,
            MenuTarget::PanelActions {
                node: main_tabs,
                key: key(2),
            },
            MenuOptions::default(),
            &DefaultMenuHostPolicy,
        ),
        Vec::new()
    );
    let bare_menu = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::PanelActions {
            node: bare_node,
            key: key(9),
        },
        MenuOptions {
            disabled_policy: DisabledPolicy::OmitDisabled,
            ..MenuOptions::default()
        },
        &DefaultMenuHostPolicy,
    );
    assert!(
        matches!(bare_menu[0], MenuSection::Layout(ref v) if v.len() == 1 && v[0].role == MenuItemRole::Zoom)
    );
    assert!(
        matches!(bare_menu[1], MenuSection::Window(ref v) if v.iter().any(|i| i.role == MenuItemRole::DockFloatingBack))
    );
    assert_eq!(bare_menu[2], MenuSection::PanelCustom(item(9)));
    assert!(
        matches!(bare_menu[3], MenuSection::Close(ref v) if v.len() == 1 && v[0].role == MenuItemRole::Close)
    );

    // 5. Floating target: default `floating_includes_zoom = true` emits leading Layout section
    //    with PinTab + Zoom(Node) for single hidden-header tabs, Zoom(Item) for bare pane,
    //    and Zoom(Root) for multi-pane; `floating_includes_zoom = false` omits Layout section.
    let fl_tabs = core.item_location(item(6)).unwrap().node;
    let single_fl = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::Floating { id: fl_id },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    assert_eq!(single_fl.len(), 4);
    assert_eq!(
        single_fl[0],
        MenuSection::Layout(vec![
            MenuItem {
                role: MenuItemRole::PinTab,
                action: DockAction::PinTab(fl_tabs, key(6)),
                enabled: true,
            },
            MenuItem {
                role: MenuItemRole::Zoom,
                action: DockAction::Zoom(MAIN_SURFACE, ZoomTarget::Node(fl_tabs)),
                enabled: true,
            },
        ])
    );
    assert_eq!(single_fl[2], MenuSection::PanelCustom(item(6)));

    let single_fl_no_zoom = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::Floating { id: fl_id },
        MenuOptions {
            floating_includes_zoom: false,
            ..MenuOptions::default()
        },
        &DefaultMenuHostPolicy,
    );
    assert_eq!(single_fl_no_zoom.len(), 3);
    assert!(matches!(single_fl_no_zoom[0], MenuSection::Window(_)));
    assert_eq!(single_fl_no_zoom[1], MenuSection::PanelCustom(item(6)));

    let multi_fl = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::Floating { id: fl_multi_id },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    assert_eq!(
        multi_fl[0],
        MenuSection::Layout(vec![MenuItem {
            role: MenuItemRole::Zoom,
            action: DockAction::Zoom(MAIN_SURFACE, ZoomTarget::Root(fl_multi_root)),
            enabled: true,
        }])
    );
    assert!(
        !multi_fl
            .iter()
            .any(|s| matches!(s, MenuSection::PanelCustom(_)))
    );

    let bare_fl_menu = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::Floating { id: bare_fl_id },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    assert_eq!(
        bare_fl_menu[0],
        MenuSection::Layout(vec![MenuItem {
            role: MenuItemRole::Zoom,
            action: DockAction::Zoom(MAIN_SURFACE, ZoomTarget::Item(item(9))),
            enabled: true,
        }])
    );

    // 6. TabList target exposes pinned & closable flags.
    let tab_list = build_menu(
        &core,
        &solved_ltr,
        MenuTarget::TabList { tabs: main_tabs },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    let MenuSection::TabList(rows) = &tab_list[0] else {
        panic!()
    };
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0].role,
        MenuItemRole::SelectTab {
            key: key(1),
            selected: true,
            closable: false,
            pinned: true,
        }
    );
    assert_eq!(
        rows[1].role,
        MenuItemRole::SelectTab {
            key: key(2),
            selected: false,
            closable: true,
            pinned: false,
        }
    );

    // 7. pop_out_leaves_open_item & custom MenuHostPolicy on pop-out surface.
    let child_tabs = core.item_location(item(10)).unwrap().node;
    assert!(pop_out_leaves_open_item(
        &core,
        MAIN_SURFACE,
        DragSource::Tab {
            tabs: main_tabs,
            key: key(1)
        }
    ));
    assert!(!pop_out_leaves_open_item(
        &core,
        CHILD,
        DragSource::Tab {
            tabs: child_tabs,
            key: key(10)
        }
    ));
    // Cross-surface mismatch must be rejected even when the passed surface has multiple items.
    assert!(!pop_out_leaves_open_item(
        &core,
        MAIN_SURFACE,
        DragSource::Tab {
            tabs: child_tabs,
            key: key(10)
        }
    ));
    assert!(!pop_out_leaves_open_item(
        &core,
        CHILD,
        DragSource::Tab {
            tabs: main_tabs,
            key: key(1)
        }
    ));

    // 8. PanelActions during ZoomTarget::Item on a tabbed item works and uses DragSource::Tab.
    core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(2))).unwrap();
    let zoomed_item_layout = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let zoomed_actions = build_menu(
        &core,
        &zoomed_item_layout,
        MenuTarget::PanelActions {
            node: main_tabs,
            key: key(2),
        },
        MenuOptions::default(),
        &DefaultMenuHostPolicy,
    );
    assert_eq!(zoomed_actions.len(), 4);
    assert_eq!(
        zoomed_actions[0],
        MenuSection::Layout(vec![MenuItem {
            role: MenuItemRole::Unzoom,
            action: DockAction::Unzoom(MAIN_SURFACE),
            enabled: true,
        }])
    );
    let expected_tab_source = DragSource::Tab {
        tabs: main_tabs,
        key: key(2),
    };
    assert_eq!(
        zoomed_actions[1],
        MenuSection::Window(vec![
            MenuItem {
                role: MenuItemRole::Float,
                action: DockAction::Float(expected_tab_source),
                enabled: true,
            },
            MenuItem {
                role: MenuItemRole::PopOut,
                action: DockAction::PopOut(expected_tab_source),
                enabled: true,
            },
        ])
    );
    assert_eq!(zoomed_actions[2], MenuSection::PanelCustom(item(2)));
    assert_eq!(
        zoomed_actions[3],
        MenuSection::Close(vec![MenuItem {
            role: MenuItemRole::Close,
            action: DockAction::Close(CloseScope::Item(item(2))),
            enabled: true,
        }])
    );
    core.unzoom(MAIN_SURFACE).unwrap();

    let child_solved = solve_in(&core, CHILD, LayoutDirection::Ltr);
    let child_menu = build_menu(
        &core,
        &child_solved,
        MenuTarget::TabContext {
            tabs: child_tabs,
            key: key(10),
        },
        MenuOptions {
            disabled_policy: DisabledPolicy::OmitDisabled,
            ..MenuOptions::default()
        },
        &StrictPolicy,
    );
    assert!(
        !child_menu
            .iter()
            .any(|s| matches!(s, MenuSection::PanelCustom(_)))
    );
    let MenuSection::Window(child_win) = child_menu
        .iter()
        .find(|s| matches!(s, MenuSection::Window(_)))
        .unwrap()
    else {
        unreachable!()
    };
    assert!(!child_win.iter().any(|i| i.role == MenuItemRole::PopOut));
    assert!(
        child_win
            .iter()
            .any(|i| i.role == MenuItemRole::DockPopOutBack)
    );
}

#[test]
fn focus_navigator_handles_rtl_tab_arrows_home_end_and_f6_regions() {
    let left_root = RootId::const_new::<10>();
    let back_fl = FloatingId::const_new::<20>();
    let front_fl = FloatingId::const_new::<21>();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::tabs([item(1), item(2), item(3), item(4)]),
        ),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(5)])),
            180.0,
        )
        .with_open(true),
    )
    .with_floating(FloatingSpec::new(
        back_fl,
        DockRoot::new(RootId::const_new::<22>(), DockNode::tabs([item(6)])),
        LogicalRect::new(40.0, 40.0, 220.0, 180.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        front_fl,
        DockRoot::new(RootId::const_new::<23>(), DockNode::tabs([item(7)])),
        LogicalRect::new(500.0, 300.0, 220.0, 180.0).unwrap(),
    ));
    let mut core =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
    core.set_item_visibility(item(2), false).unwrap();

    let main_tabs = core.item_location(item(1)).unwrap().node;
    let dock_tabs = core.item_location(item(5)).unwrap().node;
    let back_tabs = core.item_location(item(6)).unwrap().node;
    let front_tabs = core.item_location(item(7)).unwrap().node;

    // LTR: visible tabs are [1, 3, 4], selected = 1.
    let ltr = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let nav_ltr = FocusNavigator {
        core: &core,
        layout: &ltr,
    };
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusTabRight),
        Some(FocusIntent::Action(DockAction::SelectTab(
            main_tabs,
            key(3)
        )))
    );
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusTabLeft),
        Some(FocusIntent::Action(DockAction::SelectTab(
            main_tabs,
            key(4)
        )))
    );
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusFirstTab),
        None
    );
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusLastTab),
        Some(FocusIntent::Action(DockAction::SelectTab(
            main_tabs,
            key(4)
        )))
    );

    // RTL: visual right moves backward (1 -> 4), visual left moves forward (1 -> 3).
    let rtl = solve_in(&core, MAIN_SURFACE, LayoutDirection::Rtl);
    let nav_rtl = FocusNavigator {
        core: &core,
        layout: &rtl,
    };
    assert_eq!(
        nav_rtl.resolve(Some(main_tabs), FocusCommand::FocusTabRight),
        Some(FocusIntent::Action(DockAction::SelectTab(
            main_tabs,
            key(4)
        )))
    );
    assert_eq!(
        nav_rtl.resolve(Some(main_tabs), FocusCommand::FocusTabLeft),
        Some(FocusIntent::Action(DockAction::SelectTab(
            main_tabs,
            key(3)
        )))
    );

    // F6 / Shift+F6 region cycling across [Main, LeftDock, back_fl, front_fl].
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusNextRegion),
        Some(FocusIntent::FocusRegion {
            owner: SurfaceHitOwner::DockedEdge(left_root),
            node: dock_tabs,
            raise_floating: None,
        })
    );
    assert_eq!(
        nav_ltr.resolve(Some(dock_tabs), FocusCommand::FocusNextRegion),
        Some(FocusIntent::FocusRegion {
            owner: SurfaceHitOwner::Floating(back_fl),
            node: back_tabs,
            raise_floating: Some(back_fl),
        })
    );
    assert_eq!(
        nav_ltr.resolve(Some(back_tabs), FocusCommand::FocusNextRegion),
        Some(FocusIntent::FocusRegion {
            owner: SurfaceHitOwner::Floating(front_fl),
            node: front_tabs,
            raise_floating: None,
        })
    );
    assert_eq!(
        nav_ltr.resolve(Some(front_tabs), FocusCommand::FocusNextRegion),
        Some(FocusIntent::FocusRegion {
            owner: SurfaceHitOwner::Main,
            node: main_tabs,
            raise_floating: None,
        })
    );
    assert_eq!(
        nav_ltr.resolve(Some(main_tabs), FocusCommand::FocusPrevRegion),
        Some(FocusIntent::FocusRegion {
            owner: SurfaceHitOwner::Floating(front_fl),
            node: front_tabs,
            raise_floating: None,
        })
    );

    // Item zoom disables tab arrow/Home/End and F6 region cycling.
    core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    let zoomed = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let nav_zoom = FocusNavigator {
        core: &core,
        layout: &zoomed,
    };
    for cmd in [
        FocusCommand::FocusTabLeft,
        FocusCommand::FocusTabRight,
        FocusCommand::FocusFirstTab,
        FocusCommand::FocusLastTab,
        FocusCommand::FocusNextRegion,
        FocusCommand::FocusPrevRegion,
    ] {
        assert_eq!(nav_zoom.resolve(Some(main_tabs), cmd), None);
    }
}

#[test]
fn placement_sync_new_methods_and_provisional_coordinator_transitions() {
    let p1 = ViewportPlacement::physical(PhysicalRect::new(100.0, 100.0, 600.0, 400.0).unwrap());
    let p2 = ViewportPlacement::physical(PhysicalRect::new(200.0, 120.0, 640.0, 420.0).unwrap());
    let mut sync = PlacementSync::default();

    // seed_applied establishes baseline with no pending write.
    sync.seed_applied(p1, false);
    assert_eq!(sync.pending(), None);
    assert_eq!(sync.applied().unwrap().placement, p1);
    assert!(!sync.bounds_changed_since_applied());

    // request_minimized queues a presentation-only write without claiming bounds changed.
    sync.request_minimized(true);
    let min_write = sync.pending().unwrap();
    assert!(min_write.minimized);
    assert!(!sync.bounds_changed_since_applied());
    sync.acknowledge(min_write, true);
    assert_eq!(sync.pending(), None);

    // Requesting new bounds flips bounds_changed_since_applied to true.
    sync.request(p2, false);
    assert!(sync.bounds_changed_since_applied());
    let old_write = sync.pending().unwrap();

    // clear_for_unplaced_surface suppresses unchanged baseline until bounds or state differ.
    sync.clear_for_unplaced_surface(Some(p1));
    assert_eq!(sync.desired(), None);
    assert_eq!(sync.applied(), None);
    assert_eq!(sync.pending(), None);
    // Stale write from before clear is rejected.
    sync.acknowledge(old_write, true);
    assert_eq!(sync.applied(), None);
    // Unchanged baseline and minimized samples are suppressed.
    assert_eq!(sync.observe(p1, false), None);
    assert_eq!(sync.observe(p2, true), None);
    // Maximizing lifts suppression while keeping baseline normal bounds.
    let max_sample = p2.with_state(ViewportWindowState::Maximized);
    assert_eq!(
        sync.observe(max_sample, false),
        Some(p1.with_state(ViewportWindowState::Maximized))
    );
    // Subsequent identical observation is not re-emitted.
    assert_eq!(sync.observe(max_sample, false), None);

    // Maximized suppressed baseline ignores maximized screen bounds and keeps baseline intact.
    let max_baseline = p1.with_state(ViewportWindowState::Maximized);
    let screen_max =
        ViewportPlacement::physical(PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap())
            .with_state(ViewportWindowState::Maximized);
    sync.clear_for_unplaced_surface(Some(max_baseline));
    assert_eq!(sync.suppressed_baseline(), Some(max_baseline));
    assert_eq!(sync.observe(screen_max, false), None);
    assert_eq!(sync.suppressed_baseline(), Some(max_baseline));
    // Unmaximizing lifts suppression and emits the new normal placement.
    assert_eq!(sync.observe(p2, false), Some(p2));
    assert_eq!(sync.suppressed_baseline(), None);

    // ProvisionalCoordinator: toolkit-managed vs native-managed fail-closed lifecycle.
    let prov_surface = SurfaceId::const_new::<99>();
    let b1 = PhysicalRect::new(10.0, 20.0, 300.0, 200.0).unwrap();
    let b2 = PhysicalRect::new(50.0, 60.0, 300.0, 200.0).unwrap();
    let mut prov = ProvisionalCoordinator::new(prov_surface, b1);
    assert_eq!(prov.surface(), prov_surface);
    assert!(!prov.is_native_managed());
    assert!(prov.is_effectively_visible());

    // Switching to native-managed fails closed until confirmed applied.
    prov.set_native_managed(true);
    assert!(prov.is_native_managed());
    assert!(!prov.is_effectively_visible());
    let pending = prov.pending_target().unwrap();
    assert_eq!(
        pending,
        ProvisionalTarget {
            bounds: b1,
            visible: true,
            passthrough: true,
        }
    );

    // Transient apply failure requests Retry and stays hidden.
    assert_eq!(
        prov.record_apply_result(pending, false, false),
        ProvisionalTransition::Retry
    );
    assert!(!prov.is_effectively_visible());
    assert_eq!(prov.pending_target(), Some(pending));

    // Success confirms applied and makes preview effectively visible.
    assert_eq!(
        prov.record_apply_result(pending, true, false),
        ProvisionalTransition::Steady
    );
    assert!(prov.is_effectively_visible());
    assert_eq!(prov.pending_target(), None);
    assert_eq!(prov.applied(), Some(pending));

    // Move effect queues new bounds while remaining visible.
    assert_eq!(
        prov.apply_effect(&DockEffect::MoveSurface {
            surface: prov_surface,
            bounds: b2,
        }),
        ProvisionalTransition::Steady
    );
    assert!(prov.is_effectively_visible());
    assert_eq!(prov.pending_target().unwrap().bounds, b2);

    // Unrelated surface effect is ignored.
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfaceVisible {
            surface: CHILD,
            visible: false,
        }),
        ProvisionalTransition::Steady
    );
    assert!(prov.desired().visible);

    // Native-managed preview stays hidden when passthrough is requested but applied had passthrough=false.
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfacePassthrough {
            surface: prov_surface,
            passthrough: false,
        }),
        ProvisionalTransition::Steady
    );
    let non_pass_target = prov.pending_target().unwrap();
    assert!(!non_pass_target.passthrough);
    assert_eq!(
        prov.record_apply_result(non_pass_target, true, false),
        ProvisionalTransition::Steady
    );
    assert!(prov.is_effectively_visible());
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfacePassthrough {
            surface: prov_surface,
            passthrough: true,
        }),
        ProvisionalTransition::Steady
    );
    assert!(!prov.is_effectively_visible());
    let pass_target = prov.pending_target().unwrap();
    assert_eq!(
        prov.record_apply_result(pass_target, true, false),
        ProvisionalTransition::Steady
    );
    assert!(prov.is_effectively_visible());

    // Hiding emits ReleasePreviewIfHidden and drops effective visibility immediately.
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: false,
        }),
        ProvisionalTransition::ReleasePreviewIfHidden
    );
    assert!(!prov.is_effectively_visible());

    // Fatal failure latches fail-closed: no retry target, ignores subsequent non-create effects,
    // until a fresh CreateProvisionalSurface resets the latch.
    assert_eq!(
        prov.record_apply_result(prov.desired(), false, true),
        ProvisionalTransition::FailClosed
    );
    assert_eq!(prov.applied(), None);
    assert_eq!(prov.pending_target(), None);
    assert!(!prov.is_effectively_visible());
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: true,
        }),
        ProvisionalTransition::Steady
    );
    assert_eq!(
        prov.apply_effect(&DockEffect::MoveSurface {
            surface: prov_surface,
            bounds: b1,
        }),
        ProvisionalTransition::Steady
    );
    assert_eq!(prov.pending_target(), None);
    assert!(!prov.is_effectively_visible());

    // Even while failed-closed, explicit hide/close effects must still emit
    // ReleasePreviewIfHidden so hosts never leak exclusive PreviewMount leases.
    assert_eq!(
        prov.apply_effect(&DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: false,
        }),
        ProvisionalTransition::ReleasePreviewIfHidden
    );
    assert_eq!(prov.pending_target(), None);
    assert!(!prov.is_effectively_visible());
    assert_eq!(
        prov.apply_effect(&DockEffect::CloseSurface {
            surface: prov_surface,
        }),
        ProvisionalTransition::ReleasePreviewIfHidden
    );
    assert_eq!(prov.pending_target(), None);
    assert!(!prov.is_effectively_visible());

    // Fresh CreateProvisionalSurface resets the fail-closed latch.
    assert_eq!(
        prov.apply_effect(&DockEffect::CreateProvisionalSurface {
            surface: prov_surface,
            bounds: b2,
            title: None,
        }),
        ProvisionalTransition::Steady
    );
    let fresh = prov.pending_target().unwrap();
    assert_eq!(
        fresh,
        ProvisionalTarget {
            bounds: b2,
            visible: true,
            passthrough: true,
        }
    );
    assert_eq!(
        prov.record_apply_result(fresh, true, false),
        ProvisionalTransition::Steady
    );
    assert!(prov.is_effectively_visible());
}

#[test]
fn menu_tab_context_layout_tab_in_zoomed_floating_preserves_floating_id() {
    let fl_id = FloatingId::const_new::<7>();
    let fl_root = RootId::const_new::<70>();
    let sub_split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(3)), DockNode::pane(item(4))],
    )
    .unwrap();
    let fl_tabs =
        DockNode::composed_tabs([TabDecl::Item(item(2)), sub_split.named_tab("Sub Split")])
            .with_selected(1);
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, fl_tabs),
        LogicalRect::new(40.0, 40.0, 420.0, 300.0).unwrap(),
    ));
    let mut core =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let tabs_node = core.item_location(item(2)).unwrap().node;
    let layout_tab_key = core
        .tabs_members(tabs_node)
        .unwrap()
        .into_iter()
        .find(|m| matches!(m.key, TabKey::Layout(_)))
        .unwrap()
        .key;

    // Zoom the floating root so `layout.contained` is empty and the floating tree renders under `layout.main`.
    core.zoom(MAIN_SURFACE, ZoomTarget::Root(fl_root)).unwrap();
    let solved = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    assert_eq!(solved.contained.len(), 0);

    let sections = build_menu(
        &core,
        &solved,
        MenuTarget::TabContext {
            tabs: tabs_node,
            key: layout_tab_key,
        },
        MenuOptions::default(),
        &StrictPolicy,
    );
    let window_items: Vec<_> = sections
        .iter()
        .filter_map(|s| match s {
            MenuSection::Window(items) => Some(items.as_slice()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        window_items.iter().any(|item| {
            item.role == MenuItemRole::DockFloatingBack
                && item.action == DockAction::DockFloatingBack(MAIN_SURFACE, fl_id)
                && item.enabled
        }),
        "zoomed floating layout tab must resolve DockFloatingBack(fl_id), got {window_items:?}"
    );
    assert!(
        window_items
            .iter()
            .any(|item| item.role == MenuItemRole::Float && !item.enabled),
        "zoomed floating layout tab must disable Float under ShowDisabled, got {window_items:?}"
    );
    let omitted = build_menu(
        &core,
        &solved,
        MenuTarget::TabContext {
            tabs: tabs_node,
            key: layout_tab_key,
        },
        MenuOptions {
            disabled_policy: DisabledPolicy::OmitDisabled,
            ..MenuOptions::default()
        },
        &StrictPolicy,
    );
    assert!(
        !omitted
            .iter()
            .filter_map(|s| match s {
                MenuSection::Window(items) => Some(items.as_slice()),
                _ => None,
            })
            .flatten()
            .any(|item| item.role == MenuItemRole::Float),
        "zoomed floating layout tab must omit Float under OmitDisabled"
    );
}

#[test]
fn round3_toggle_edge_dock_live_policy_focus_live_selected_and_zoom_tab_menu() {
    struct OnlyItem3Zoomable;
    impl MenuHostPolicy for OnlyItem3Zoomable {
        fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
            core.can_zoom_with(surface, target, |id| id == item(3))
                .is_ok()
        }
        fn can_zoom_tab(
            &self,
            core: &Dockspace,
            surface: SurfaceId,
            tabs: NodeId,
            key: TabKey,
        ) -> bool {
            core.can_zoom_tab_with(surface, tabs, key, |id| id == item(3))
                .is_ok()
        }
    }

    let left_root = RootId::const_new::<80>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::central_tabs([item(1), item(2), item(3)]),
        ),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(4)])),
            200.0,
        )
        .with_open(true),
    );
    let mut core =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let solved = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let tabs = core.item_location(item(1)).unwrap().node;

    // 1. ToggleEdgeDock::eligible consults live policy and live edge-dock existence.
    assert!(
        DockAction::ToggleEdgeDock(MAIN_SURFACE, DockSide::Left).eligible(&core, Some(&solved))
    );
    core.policy_mut().allow_edge_dock_toggle = false;
    assert!(
        !DockAction::ToggleEdgeDock(MAIN_SURFACE, DockSide::Left).eligible(&core, Some(&solved))
    );
    core.policy_mut().allow_edge_dock_toggle = true;

    // 2. FocusNavigator consecutive same-frame FocusTabRight/Left/First reads live core.selected_tab.
    let nav = FocusNavigator {
        core: &core,
        layout: &solved,
    };
    assert_eq!(
        nav.resolve(Some(tabs), FocusCommand::FocusTabRight),
        Some(FocusIntent::Action(DockAction::SelectTab(tabs, key(2))))
    );
    core.select_tab(tabs, key(2)).unwrap();
    // Without re-solving `solved` (whose `tabs.selected` is still `key(1)`), FocusTabRight must advance to key(3)!
    let nav2 = FocusNavigator {
        core: &core,
        layout: &solved,
    };
    assert_eq!(
        nav2.resolve(Some(tabs), FocusCommand::FocusTabRight),
        Some(FocusIntent::Action(DockAction::SelectTab(tabs, key(3))))
    );
    assert_eq!(
        nav2.resolve(Some(tabs), FocusCommand::FocusTabLeft),
        Some(FocusIntent::Action(DockAction::SelectTab(tabs, key(1))))
    );
    assert_eq!(
        nav2.resolve(Some(tabs), FocusCommand::FocusFirstTab),
        Some(FocusIntent::Action(DockAction::SelectTab(tabs, key(1))))
    );

    // 3. MenuTarget::TabContext emits DockAction::ZoomTab and consults policy.can_zoom_tab for unselected key.
    let sections = build_menu(
        &core,
        &solved,
        MenuTarget::TabContext { tabs, key: key(3) },
        MenuOptions::default(),
        &OnlyItem3Zoomable,
    );
    let zoom_item = sections
        .iter()
        .filter_map(|s| match s {
            MenuSection::Layout(items) => Some(items.as_slice()),
            _ => None,
        })
        .flatten()
        .find(|i| i.role == MenuItemRole::Zoom)
        .expect("Zoom item in TabContext");
    assert_eq!(
        zoom_item.action,
        DockAction::ZoomTab(MAIN_SURFACE, tabs, key(3))
    );
    assert!(zoom_item.enabled);
}

#[cfg(feature = "chrome")]
#[test]
fn host_reexports_a11y_module_when_chrome_enabled() {
    let core = model();
    let solved = solve_in(&core, MAIN_SURFACE, LayoutDirection::Ltr);
    let mut tree = dockspace_host::a11y::A11yTree::new();
    tree.project_into(&core, &solved, None);
    assert!(tree.root.is_some());
    assert!(
        tree.find(dockspace_host::a11y::A11yIdentity::Surface(MAIN_SURFACE))
            .is_some()
    );
}

#[cfg(feature = "multiview")]
mod multiview_placement {
    use dockspace::*;
    use dockspace_host::placement::*;

    fn phys(x: f64, y: f64, w: f64, h: f64) -> PhysicalRect {
        PhysicalRect::new(x, y, w, h).unwrap()
    }

    fn logi(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
        LogicalRect::new(x, y, w, h).unwrap()
    }

    #[test]
    fn observe_and_plan_native_placement_respect_scale_floor_and_state_sequence() {
        let bounds = phys(100.0, 200.0, 800.0, 600.0);
        // Scale floor 0.25 applies to tiny scales; NaN falls back to 1.0.
        let obs = observe_native_placement(
            NativePlacementSnapshot {
                state: WindowPresentation::Normal,
                normal_bounds: Some(bounds),
                desktop_logical: false,
            },
            0.1,
        );
        assert_eq!(
            obs,
            ObservedPlacement::Ready(ViewportPlacement {
                bounds,
                coordinate_space: ViewportCoordinateSpace::Physical,
                scale_factor: 0.25,
                state: ViewportWindowState::Normal,
            })
        );
        let obs_nan = observe_native_placement(
            NativePlacementSnapshot {
                state: WindowPresentation::Maximized,
                normal_bounds: Some(bounds),
                desktop_logical: true,
            },
            f64::NAN,
        );
        assert_eq!(
            obs_nan,
            ObservedPlacement::Ready(ViewportPlacement {
                bounds,
                coordinate_space: ViewportCoordinateSpace::Logical,
                scale_factor: 1.0,
                state: ViewportWindowState::Maximized,
            })
        );
        // Zero and negative scales fall back to 1.0 rather than clamping to 0.25.
        for bad_scale in [0.0, -1.0] {
            let obs_bad = observe_native_placement(
                NativePlacementSnapshot {
                    state: WindowPresentation::Normal,
                    normal_bounds: Some(bounds),
                    desktop_logical: false,
                },
                bad_scale,
            );
            assert_eq!(
                obs_bad,
                ObservedPlacement::Ready(ViewportPlacement {
                    bounds,
                    coordinate_space: ViewportCoordinateSpace::Physical,
                    scale_factor: 1.0,
                    state: ViewportWindowState::Normal,
                })
            );
            let mon = DesktopMonitor {
                work_area: bounds,
                bounds,
                scale_factor: bad_scale,
                desktop_logical: false,
                is_primary: true,
            };
            assert_eq!(mon.to_work_area().scale_factor.get(), 1.0);
        }
        assert_eq!(
            observe_native_placement(
                NativePlacementSnapshot {
                    state: WindowPresentation::Maximized,
                    normal_bounds: None,
                    desktop_logical: false,
                },
                1.0,
            ),
            ObservedPlacement::StateOnly(ViewportWindowState::Maximized)
        );
        assert_eq!(
            observe_native_placement(
                NativePlacementSnapshot {
                    state: WindowPresentation::Minimized,
                    normal_bounds: Some(bounds),
                    desktop_logical: false,
                },
                1.0,
            ),
            ObservedPlacement::Minimized
        );

        let monitor = MonitorWorkArea::physical(
            phys(0.0, 0.0, 1920.0, 1040.0),
            phys(0.0, 0.0, 1920.0, 1080.0),
            ScaleFactor::ONE,
            true,
        );
        let saved = ViewportPlacement::physical(bounds).with_state(ViewportWindowState::Maximized);
        // require_monitors = true returns Ok(None) when monitor list is empty.
        assert_eq!(
            resolve_native_placement(saved, &[], false, true).unwrap(),
            None
        );
        assert!(
            resolve_native_placement(saved, &[], false, false)
                .unwrap()
                .is_some()
        );

        let resolved = resolve_native_placement(saved, &[monitor], false, true)
            .unwrap()
            .unwrap();
        let from_normal = plan_native_placement_apply(resolved, Some(WindowPresentation::Normal));
        assert!(!from_normal.restore_normal_first);
        assert!(from_normal.maximize_after);
        assert_eq!(from_normal.bounds, bounds);
        assert_eq!(
            from_normal.applied_placement,
            resolved.to_viewport_placement()
        );

        let from_max = plan_native_placement_apply(resolved, Some(WindowPresentation::Maximized));
        assert!(from_max.restore_normal_first);
        assert!(from_max.maximize_after);
    }

    #[test]
    fn mixed_dpi_seam_macos_screen_local_and_empty_monitor_fallback() {
        // 1. Mixed-DPI Win32: primary 1x (0..1920), secondary 2x (1920..5760).
        let m0 = DesktopMonitor {
            bounds: phys(0.0, 0.0, 1920.0, 1080.0),
            work_area: phys(0.0, 0.0, 1920.0, 1040.0),
            scale_factor: 1.0,
            desktop_logical: false,
            is_primary: true,
        };
        let m1 = DesktopMonitor {
            bounds: phys(1920.0, 0.0, 3840.0, 2160.0),
            work_area: phys(1920.0, 0.0, 3840.0, 2080.0),
            scale_factor: 2.0,
            desktop_logical: false,
            is_primary: false,
        };
        let d0 = ToolkitDisplay::new(10u32, logi(0.0, 0.0, 1920.0, 1080.0), true)
            .with_visible_bounds(logi(0.0, 0.0, 1920.0, 1040.0));
        let d1 = ToolkitDisplay::new(20u32, logi(960.0, 0.0, 1920.0, 1080.0), false)
            .with_visible_bounds(logi(960.0, 0.0, 1920.0, 1040.0));
        assert_eq!(match_display(&m0, &[d0, d1]).unwrap().id, 10);
        assert_eq!(match_display(&m1, &[d0, d1]).unwrap().id, 20);

        // Window on secondary 2x display: physical (2120, 200, 1200, 800) -> logical (1060, 100, 600, 400).
        let on_m1 = ViewportPlacement {
            bounds: phys(2120.0, 200.0, 1200.0, 800.0),
            coordinate_space: ViewportCoordinateSpace::Physical,
            scale_factor: 2.0,
            state: ViewportWindowState::Normal,
        };
        let proj =
            project_placement_to_displays(on_m1, &[m0, m1], &[d0, d1], Some(10), false).unwrap();
        assert_eq!(proj.display_id, Some(20));
        assert_eq!(proj.bounds, logi(1060.0, 100.0, 600.0, 400.0));

        // Exact seam center x = 1920.0 belongs to half-open m1 (1920..5760).
        let seam = ViewportPlacement {
            bounds: phys(1620.0, 200.0, 600.0, 400.0),
            coordinate_space: ViewportCoordinateSpace::Physical,
            scale_factor: 1.0,
            state: ViewportWindowState::Normal,
        };
        let proj_seam =
            project_placement_to_displays(seam, &[m0, m1], &[d0, d1], Some(10), false).unwrap();
        assert_eq!(proj_seam.display_id, Some(20));

        // 2. macOS AppKit (desktop_logical = true): screen-local origin subtraction on secondary and negative-left screen.
        let mac0 = DesktopMonitor {
            bounds: phys(0.0, 0.0, 1440.0, 900.0),
            work_area: phys(0.0, 25.0, 1440.0, 875.0),
            scale_factor: 2.0,
            desktop_logical: true,
            is_primary: true,
        };
        let mac1 = DesktopMonitor {
            bounds: phys(-1920.0, 0.0, 1920.0, 1080.0),
            work_area: phys(-1920.0, 25.0, 1920.0, 1055.0),
            scale_factor: 2.0,
            desktop_logical: true,
            is_primary: false,
        };
        let mac_d0 = ToolkitDisplay::new(1u32, logi(0.0, 0.0, 1440.0, 900.0), true)
            .with_visible_bounds(logi(0.0, 25.0, 1440.0, 875.0));
        let mac_d1 = ToolkitDisplay::new(2u32, logi(-1920.0, 0.0, 1920.0, 1080.0), false)
            .with_visible_bounds(logi(-1920.0, 25.0, 1920.0, 1055.0));
        let mac_saved =
            ViewportPlacement::logical(phys(-1820.0, 100.0, 600.0, 400.0), 2.0).unwrap();
        let mac_proj = project_placement_to_displays(
            mac_saved,
            &[mac0, mac1],
            &[mac_d0, mac_d1],
            Some(1),
            true,
        )
        .unwrap();
        assert_eq!(mac_proj.display_id, Some(2));
        assert_eq!(mac_proj.bounds, logi(100.0, 100.0, 600.0, 400.0));

        // 3. Empty monitors fallback sorted strictly by (id != origin_display, !is_primary).
        let offscreen =
            ViewportPlacement::logical(phys(9000.0, 9000.0, 500.0, 300.0), 1.0).unwrap();
        // Prefers origin_display (non-primary id=2) over primary id=1.
        let fb_origin =
            project_placement_to_displays(offscreen, &[], &[mac_d0, mac_d1], Some(2), true)
                .unwrap();
        assert_eq!(fb_origin.display_id, Some(2));
        // Screen-local offset from (-1920, 0) with visible y=25 + 48 = 73.
        assert_eq!(fb_origin.bounds, logi(48.0, 73.0, 500.0, 300.0));

        // Without matching origin_display, prefers primary (id=1).
        let fb_primary =
            project_placement_to_displays(offscreen, &[], &[mac_d1, mac_d0], Some(999), true)
                .unwrap();
        assert_eq!(fb_primary.display_id, Some(1));
        assert_eq!(fb_primary.bounds, logi(48.0, 73.0, 500.0, 300.0));

        // 4. project_logical_pop_out scales physical vs logical and resets state to Normal.
        let parent_phys = ViewportPlacement {
            bounds: phys(100.0, 100.0, 1200.0, 800.0),
            coordinate_space: ViewportCoordinateSpace::Physical,
            scale_factor: 2.0,
            state: ViewportWindowState::Maximized,
        };
        let pop_phys = project_logical_pop_out(
            parent_phys,
            LogicalPoint::new(48.0, 48.0).unwrap(),
            LogicalSize::new(560.0, 390.0).unwrap(),
        )
        .unwrap();
        assert_eq!(pop_phys.state, ViewportWindowState::Normal);
        assert_eq!(pop_phys.bounds, phys(196.0, 196.0, 1120.0, 780.0));

        let parent_log = ViewportPlacement::logical(phys(100.0, 100.0, 800.0, 600.0), 2.0)
            .unwrap()
            .with_state(ViewportWindowState::Maximized);
        let pop_log = project_logical_pop_out(
            parent_log,
            LogicalPoint::new(48.0, 48.0).unwrap(),
            LogicalSize::new(560.0, 390.0).unwrap(),
        )
        .unwrap();
        assert_eq!(pop_log.state, ViewportWindowState::Normal);
        assert_eq!(pop_log.bounds, phys(148.0, 148.0, 560.0, 390.0));
    }

    #[test]
    fn zoomed_scale_separates_macos_zoom_from_win32_ppp_and_fallback_prefers_off_origin_host() {
        // macOS Retina (native=2.0, zoom=1.5 => ppp=3.0, desktop_units=1.5).
        let mac = ZoomedScale::new(3.0, Some(2.0), true);
        assert_eq!(mac.native_scale(), 2.0);
        assert_eq!(mac.toolkit_pixels_per_point(), 3.0);
        assert!(mac.desktop_logical());
        assert!((mac.zoom() - 1.5).abs() < 1e-12);
        assert!((mac.desktop_units() - 1.5).abs() < 1e-12);

        let outer = logi(100.0, 50.0, 400.0, 300.0);
        let mac_p = mac
            .outer_to_placement(outer, ViewportWindowState::Normal)
            .unwrap();
        assert_eq!(mac_p.coordinate_space, ViewportCoordinateSpace::Logical);
        assert_eq!(mac_p.scale_factor, 2.0);
        assert_eq!(mac_p.bounds, phys(150.0, 75.0, 600.0, 450.0));
        let (mac_rt, mac_max) = mac.placement_to_toolkit_rect(mac_p, None).unwrap();
        assert!(!mac_max);
        assert_eq!(mac_rt, outer);

        // Win32 150% DPI + 2x UI zoom (native=1.5, ppp=3.0 => zoom=2.0, desktop_units=3.0).
        let win = ZoomedScale::new(3.0, Some(1.5), false);
        assert!(!win.desktop_logical());
        assert!((win.zoom() - 2.0).abs() < 1e-12);
        assert!((win.desktop_units() - 3.0).abs() < 1e-12);
        let win_p = win
            .outer_to_placement(outer, ViewportWindowState::Maximized)
            .unwrap();
        assert_eq!(win_p.coordinate_space, ViewportCoordinateSpace::Physical);
        assert_eq!(win_p.scale_factor, 1.5);
        assert_eq!(win_p.bounds, phys(300.0, 150.0, 1200.0, 900.0));
        let (win_rt, win_max) = win.placement_to_toolkit_rect(win_p, None).unwrap();
        assert!(win_max);
        assert_eq!(win_rt, outer);

        // Scale floor 0.25 when inputs are tiny.
        let tiny = ZoomedScale::new(0.05, Some(0.1), false);
        assert_eq!(tiny.native_scale(), 0.25);
        assert_eq!(tiny.toolkit_pixels_per_point(), 0.25);

        // fallback_monitor_rect: when monitor (0, 0, 1920, 1080) contains host center, return monitor;
        // when host sits on a secondary display outside (0, 0, 1920, 1080), prefer host rect!
        let mon_size = LogicalSize::new(1920.0, 1080.0).unwrap();
        let on_primary = logi(100.0, 100.0, 800.0, 600.0);
        assert_eq!(
            ZoomedScale::fallback_monitor_rect(Some(on_primary), Some(mon_size)),
            Some(logi(0.0, 0.0, 1920.0, 1080.0))
        );
        let on_secondary = logi(2100.0, 100.0, 800.0, 600.0);
        assert_eq!(
            ZoomedScale::fallback_monitor_rect(Some(on_secondary), Some(mon_size)),
            Some(on_secondary)
        );
        assert_eq!(
            ZoomedScale::fallback_monitor_rect(Some(on_secondary), None),
            Some(on_secondary)
        );
        assert_eq!(ZoomedScale::fallback_monitor_rect(None, None), None);
    }
}

#[cfg(feature = "chrome")]
#[test]
fn host_integration_guide_blueprints_compile_and_execute() {
    use dockspace::{
        CloseScope, DefaultMetrics, DockEffect, DockEvent, DockLayout, DockNode, DockPolicy,
        Dockspace, DragSource, ItemId, LayoutDirection, LogicalRect, MAIN_SURFACE, NodeId,
        SolveBuffers, SurfaceId, TabKey, ZoomTarget,
    };
    use dockspace_chrome::{
        ChromeSurfaceState, SurfaceHitOptions, TabMeasurement, TabStripConfig, TabStripRequest,
        color::{Srgba8, composite_srgb_over, prefer_dark_ink_on_srgb, relative_luminance_srgb},
    };
    use dockspace_host::prelude::*;
    use std::time::Duration;

    struct GuideViewer {
        closable: bool,
        unzoomable: ItemId,
    }
    impl GuideViewer {
        fn closable(&self, _id: ItemId) -> bool {
            self.closable
        }
        fn zoomable(&self, id: ItemId) -> bool {
            id != self.unzoomable
        }
    }

    struct MyMenuPolicy<'a> {
        viewer: &'a GuideViewer,
    }
    impl MenuHostPolicy for MyMenuPolicy<'_> {
        fn can_close_scope(&self, core: &Dockspace, scope: CloseScope) -> bool {
            core.can_close_scope(scope).is_ok()
                && core
                    .all_in_scope(scope, |id| self.viewer.closable(id))
                    .unwrap_or(false)
        }
        fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
            core.can_zoom_with(surface, target, |id| self.viewer.zoomable(id))
                .is_ok()
        }
        fn can_zoom_tab(
            &self,
            core: &Dockspace,
            surface: SurfaceId,
            tabs: NodeId,
            key: TabKey,
        ) -> bool {
            core.can_zoom_tab_with(surface, tabs, key, |id| self.viewer.zoomable(id))
                .is_ok()
        }
        fn can_pop_out(&self, core: &Dockspace, surface: SurfaceId, source: DragSource) -> bool {
            pop_out_leaves_open_item(core, surface, source)
        }
    }

    struct SingleWindowHost {
        core: Dockspace,
        session: SessionState,
        close: CloseCoordinator,
        buffers: SolveBuffers,
        chrome: ChromeSurfaceState,
        input: ChromeInputStateMachine,
        hover_reveal: HoverRevealTimer<u32>,
        events: Vec<DockEvent>,
        effects: Vec<DockEffect>,
    }

    impl SingleWindowHost {
        fn new() -> Result<Self, dockspace::DockError> {
            let layout = DockLayout::single(DockNode::central_tabs([
                ItemId::const_new::<1>(),
                ItemId::const_new::<2>(),
            ]));
            let core = Dockspace::from_layout(layout, DockPolicy::default())?;
            let session = SessionState::new(&core);
            Ok(Self {
                core,
                session,
                close: CloseCoordinator::single_window(),
                buffers: SolveBuffers::default(),
                chrome: ChromeSurfaceState::default(),
                input: ChromeInputStateMachine::new(ChromeInputConfig::default()),
                hover_reveal: HoverRevealTimer::default(),
                events: Vec::new(),
                effects: Vec::new(),
            })
        }

        fn frame(
            &mut self,
            bounds: LogicalRect,
            direction: LayoutDirection,
            now: Duration,
            events: &[ChromeEvent],
        ) -> Result<FrameDemand, dockspace::DockError> {
            let stamp = SessionStamp {
                session: self.session.session(),
                instance: SurfaceInstance(MAIN_SURFACE, 1),
            };
            if let Some(prev) = self.buffers.layout() {
                let mut intents = Vec::new();
                for &ev in events {
                    self.input.handle(
                        stamp,
                        &mut self.chrome,
                        prev,
                        SurfaceHitOptions::default(),
                        ev,
                        &mut intents,
                    );
                }
                for intent in intents.drain(..) {
                    match intent {
                        ChromeIntent::Raise(id) => {
                            let _ = self.core.bring_floating_to_front(MAIN_SURFACE, id);
                        }
                        ChromeIntent::Select(tabs, key) => {
                            let _ = self.core.select_tab(tabs, key);
                        }
                        ChromeIntent::Close(_tabs, key) => {
                            let _ = self.close.request(
                                &mut self.core,
                                key.close_scope(),
                                CloseAuthority::Interactive,
                                true,
                            );
                        }
                        ChromeIntent::Zoom(tabs, key) => {
                            if self.core.can_unzoom(MAIN_SURFACE) {
                                let _ = self.core.unzoom(MAIN_SURFACE);
                            } else {
                                let _ = self.core.zoom_tab(MAIN_SURFACE, tabs, key);
                            }
                        }
                        _ => {}
                    }
                }
            }
            self.core.drain_events_into(&mut self.events);
            self.core.drain_effects_into(&mut self.effects);

            let layout = self.core.solve_frame_into(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                &mut self.buffers,
            )?;
            self.chrome.clear_actions();
            self.chrome.prune_nodes(|node| self.core.has_tabs(node));
            for tabs in layout.all_tabs() {
                let Some(header) = tabs.header_bounds else {
                    continue;
                };
                let strip = TabStripRequest::new(header, &tabs.members)
                    .direction(direction)
                    .config(TabStripConfig::default())
                    .scroll_offset(self.chrome.scroll_offset(tabs.node))
                    .solve(|m| {
                        TabMeasurement::new(84.0)
                            .with_closable(self.core.can_close_tab(tabs.node, m.key))
                    });
                self.chrome.set_strip(MAIN_SURFACE, tabs.node, strip);
            }
            Ok(FrameDemand::from_frame(&self.core, layout)
                .merge(self.hover_reveal.into_frame_demand(now)))
        }
    }

    // Verify dockspace_chrome::color WCAG re-exports work cleanly from the submodule.
    let bg = Srgba8::rgb(24, 24, 28);
    let blended = composite_srgb_over([255, 255, 255, 128], [bg.r, bg.g, bg.b]);
    assert!(
        relative_luminance_srgb(blended[0], blended[1], blended[2])
            > relative_luminance_srgb(bg.r, bg.g, bg.b)
    );
    assert!(!prefer_dark_ink_on_srgb(bg.r, bg.g, bg.b));

    // Verify Level 1 SingleWindowHost blueprint + CloseCoordinator::single_window() / Default.
    let mut host = SingleWindowHost::new().unwrap();
    assert_eq!(
        host.close.shutdown(),
        CloseCoordinator::default().shutdown()
    );
    let bounds = LogicalRect::new(0.0, 0.0, 960.0, 600.0).unwrap();

    // First frame populates chrome strips.
    let demand = host
        .frame(bounds, LayoutDirection::Ltr, Duration::from_millis(0), &[])
        .unwrap();
    assert!(!demand.animate);

    // Verify MyMenuPolicy with unselected zoomable tab 2 while selected tab 1 is non-zoomable.
    let tabs_node = host
        .core
        .item_location(ItemId::const_new::<1>())
        .unwrap()
        .node;
    let solved = host
        .core
        .solve_frame_into(
            MAIN_SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut host.buffers,
        )
        .unwrap();
    let viewer = GuideViewer {
        closable: true,
        unzoomable: ItemId::const_new::<1>(),
    };
    let policy = MyMenuPolicy { viewer: &viewer };
    let sections = build_menu(
        &host.core,
        solved,
        MenuTarget::TabContext {
            tabs: tabs_node,
            key: TabKey::Item(ItemId::const_new::<2>()),
        },
        MenuOptions::default(),
        &policy,
    );
    let zoom_action = sections
        .iter()
        .filter_map(|s| match s {
            MenuSection::Layout(items) => Some(items.as_slice()),
            _ => None,
        })
        .flatten()
        .find(|item| item.role == MenuItemRole::Zoom)
        .unwrap();
    assert!(zoom_action.enabled);
    assert_eq!(
        zoom_action.action,
        DockAction::ZoomTab(
            MAIN_SURFACE,
            tabs_node,
            TabKey::Item(ItemId::const_new::<2>())
        )
    );

    // Dispatch click on second tab through SingleWindowHost::frame.
    let tab2_pt = host.chrome.strip(tabs_node).unwrap().tabs[1]
        .visible_bounds
        .center();
    let sample = PointerSample {
        point: tab2_pt,
        now: Duration::from_millis(16),
    };
    let demand = host
        .frame(
            bounds,
            LayoutDirection::Ltr,
            sample.now,
            &[ChromeEvent::Down(Button::Primary, sample, Some(1))],
        )
        .unwrap();
    assert!(!demand.animate);
    assert_eq!(
        host.core.selected_tab(tabs_node),
        Some(TabKey::Item(ItemId::const_new::<2>()))
    );

    // Execute ZoomTab and verify DragPillOptions default cleanly compiles.
    host.core
        .zoom_tab(
            MAIN_SURFACE,
            tabs_node,
            TabKey::Item(ItemId::const_new::<2>()),
        )
        .unwrap();
    let _ = host.close.request(
        &mut host.core,
        CloseScope::Item(ItemId::const_new::<1>()),
        CloseAuthority::Interactive,
        true,
    );
    host.core.drain_events_into(&mut host.events);
    host.core.drain_effects_into(&mut host.effects);
    assert!(host.core.can_unzoom(MAIN_SURFACE));
    assert!(host.core.item_location(ItemId::const_new::<1>()).is_none());
    assert_ne!(host.events.len(), 0);
    assert_eq!(
        DragPillOptions::default(),
        DragPillOptions {
            docking_with_shift: false,
            supports_tear_off: false,
        }
    );
}

#[test]
fn select_tab_and_focus_respect_live_visibility_and_zoom() {
    let rect = |x, y, w, h| LogicalRect::new(x, y, w, h).unwrap();
    // 1. P1-7 & P2: DockAction::SelectTab rejects hidden tab; FocusNavigator respects live zoom
    //    even against a pre-zoom solved layout snapshot.
    let left_root = RootId::const_new::<41>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1), item(2)])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(3)])),
            180.0,
        )
        .with_open(true),
    );
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let tabs_node = ds.item_location(item(1)).unwrap().node;
    ds.set_item_visibility(item(2), false).unwrap();
    assert!(!DockAction::SelectTab(tabs_node, TabKey::Item(item(2))).eligible(&ds, None));
    ds.set_item_visibility(item(2), true).unwrap();
    assert!(DockAction::SelectTab(tabs_node, TabKey::Item(item(2))).eligible(&ds, None));

    let pre_zoom = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 900.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    let nav = FocusNavigator {
        core: &ds,
        layout: &pre_zoom,
    };
    assert_eq!(
        nav.resolve(Some(tabs_node), FocusCommand::FocusNextTab),
        None
    );
    assert_eq!(
        nav.resolve(Some(tabs_node), FocusCommand::FocusPrevTab),
        None
    );
    assert_eq!(
        nav.resolve(Some(tabs_node), FocusCommand::FocusNextRegion),
        None
    );
    assert_eq!(
        nav.resolve(Some(tabs_node), FocusCommand::FocusPrevRegion),
        None
    );
}

#[cfg(feature = "chrome")]
#[test]
fn invalid_scroll_step_uses_default() {
    use dockspace_chrome::ChromeSurfaceState;
    use dockspace_host::prelude::*;
    use std::time::Duration;
    let rect = |x, y, w, h| LogicalRect::new(x, y, w, h).unwrap();
    // 2. P2: ChromeInputStateMachine sanitizes non-finite/non-positive scroll_step.
    let mut machine = ChromeInputStateMachine::new(ChromeInputConfig {
        scroll_step: f64::NAN,
        ..ChromeInputConfig::default()
    });
    let mut chrome = ChromeSurfaceState::default();
    let ds_narrow = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2), item(3), item(4)])),
        DockPolicy::default(),
    )
    .unwrap();
    let narrow_layout = ds_narrow
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 220.0, 200.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let narrow_node = narrow_layout.all_tabs().next().unwrap().node;
    let narrow_header = narrow_layout
        .tabs(narrow_node)
        .unwrap()
        .header_bounds
        .unwrap();
    let narrow_strip = dockspace_chrome::TabStripRequest::new(
        narrow_header,
        &narrow_layout.tabs(narrow_node).unwrap().members,
    )
    .config(dockspace_chrome::TabStripConfig {
        min_tab_width: 80.0,
        max_tab_width: 80.0,
        ..dockspace_chrome::TabStripConfig::default()
    })
    .solve(|_| dockspace_chrome::TabMeasurement::new(70.0));
    let fwd = narrow_strip.scroll_forward.expect("scroll forward button");
    chrome.set_strip(MAIN_SURFACE, narrow_node, narrow_strip);
    let stamp = SessionStamp {
        session: HostSession::default(),
        instance: SurfaceInstance(MAIN_SURFACE, 1),
    };
    let mut intents = Vec::new();
    let down = PointerSample {
        point: fwd.center(),
        now: Duration::from_millis(10),
    };
    machine.handle(
        stamp,
        &mut chrome,
        &narrow_layout,
        dockspace_chrome::SurfaceHitOptions::default(),
        ChromeEvent::Down(Button::Primary, down, Some(1)),
        &mut intents,
    );
    machine.handle(
        stamp,
        &mut chrome,
        &narrow_layout,
        dockspace_chrome::SurfaceHitOptions::default(),
        ChromeEvent::Up(
            Button::Primary,
            PointerSample {
                point: fwd.center(),
                now: Duration::from_millis(20),
            },
        ),
        &mut intents,
    );
    assert!(chrome.scroll_offset(narrow_node) > 0.0);
}

#[test]
fn rebuild_effects_preserves_rebound_and_deduplicates_retired_surfaces() {
    use dockspace_host::prelude::*;
    // 3. P2: ReconcilePlan::rebuild_effects skips CloseSurface for rebound surfaces and deduplicates.
    let pop = SurfaceId::const_new::<9>();
    let gone = SurfaceId::const_new::<10>();
    let mut ds_pop = Dockspace::from_layout(
        DockLayout::new([
            DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
            ),
            DockSurface::new(
                pop,
                DockRoot::new(RootId::const_new::<90>(), DockNode::pane(item(2))),
            ),
        ])
        .unwrap(),
        DockPolicy::default(),
    )
    .unwrap();
    let delivered = |title| DeliveredWindow {
        mount: (),
        title,
        title_item: None,
        placement: None,
    };
    let slots = [
        ExistingWindowSlot {
            instance: SurfaceInstance(pop, 1),
            kind: dockspace::SurfaceKind::PopOut,
            state: WindowSlotState::Ready,
            handle: delivered(None),
        },
        // Duplicate slot for the same rebound pop-out surface.
        ExistingWindowSlot {
            instance: SurfaceInstance(pop, 2),
            kind: dockspace::SurfaceKind::PopOut,
            state: WindowSlotState::Opening,
            handle: delivered(None),
        },
        // Duplicate vanished slots for `gone`.
        ExistingWindowSlot {
            instance: SurfaceInstance(gone, 3),
            kind: dockspace::SurfaceKind::PopOut,
            state: WindowSlotState::Ready,
            handle: delivered(None),
        },
        ExistingWindowSlot {
            instance: SurfaceInstance(gone, 4),
            kind: dockspace::SurfaceKind::PopOut,
            state: WindowSlotState::Closing,
            handle: delivered(None),
        },
    ];
    let plan = ReconcilePlan::diff(&ds_pop, slots);
    let mut queue = Vec::new();
    plan.rebuild_effects(&mut ds_pop, &mut queue);
    assert!(
        !queue.iter().any(
            |e| matches!(e, dockspace::DockEffect::CloseSurface { surface } if *surface == pop)
        ),
        "rebound surface must not receive CloseSurface from duplicate retired slot"
    );
    assert_eq!(
        queue
            .iter()
            .filter(
                |e| matches!(e, dockspace::DockEffect::CloseSurface { surface } if *surface == gone)
            )
            .count(),
        1,
        "CloseSurface effects must be deduplicated"
    );
}

#[test]
fn external_ownership_expires_even_if_the_entire_internal_drag_was_unobserved() {
    use dockspace_host::gesture::{GestureCoordinator, GesturePhase};
    let mut core = model();
    let tabs = core.item_location(item(1)).unwrap().node;
    let mut gestures = GestureCoordinator::default();
    gestures.begin_external_drag(&mut core);
    core.begin_drag(
        DragSource::Tab { tabs, key: key(1) },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    assert!(core.cancel_drag());
    assert_eq!(gestures.phase(&core), GesturePhase::Idle);
    assert!(!gestures.end_external_drag(&mut core));
}

#[test]
fn live_selection_hiding_and_pinning_override_presented_tab_metadata() {
    use FocusCommand::*;
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut core = model();
        let layout = solve_in(&core, MAIN_SURFACE, dir);
        let node = core.item_location(item(1)).unwrap().node;
        let (forward, backward) = if dir == LayoutDirection::Ltr {
            (FocusTabRight, FocusTabLeft)
        } else {
            (FocusTabLeft, FocusTabRight)
        };
        let navigate = |core: &Dockspace, cmd| {
            FocusNavigator {
                core,
                layout: &layout,
            }
            .resolve(Some(node), cmd)
        };
        let select = |i| Some(FocusIntent::Action(DockAction::SelectTab(node, key(i))));
        core.set_item_visibility(item(2), false).unwrap();
        assert_eq!(navigate(&core, forward), select(3));
        core.select_tab(node, key(3)).unwrap();
        assert_eq!(navigate(&core, backward), select(1));
        core.pin_tab(node, key(3)).unwrap();
        let menu = |core: &Dockspace, target, disabled_policy| {
            build_menu(
                core,
                &layout,
                target,
                MenuOptions {
                    disabled_policy,
                    ..Default::default()
                },
                &DefaultMenuHostPolicy,
            )
        };
        for policy in [DisabledPolicy::OmitDisabled, DisabledPolicy::ShowDisabled] {
            let sections = menu(&core, MenuTarget::TabList { tabs: node }, policy);
            let [MenuSection::TabList(rows)] = sections.as_slice() else {
                panic!("expected tab list")
            };
            assert_eq!(
                rows.iter()
                    .find(|m| m.action == DockAction::SelectTab(node, key(2)))
                    .map(|m| m.enabled),
                (policy == DisabledPolicy::ShowDisabled).then_some(false)
            );
            for row in rows {
                let MenuItemRole::SelectTab {
                    key: k,
                    selected,
                    pinned,
                    ..
                } = row.role
                else {
                    panic!()
                };
                assert_eq!((selected, pinned), (k == key(3), k == key(3)));
            }
            let panel = |i| {
                menu(
                    &core,
                    MenuTarget::PanelActions { node, key: key(i) },
                    policy,
                )
            };
            let context = |i| {
                menu(
                    &core,
                    MenuTarget::TabContext {
                        tabs: node,
                        key: key(i),
                    },
                    policy,
                )
            };
            assert_eq!(panel(1), []);
            assert_ne!(panel(3), []);
            assert_ne!(context(1), []);
            assert_eq!(context(2), []);
        }
        core.set_item_visibility(item(1), false).unwrap();
        core.set_item_visibility(item(5), false).unwrap();
        assert_eq!(navigate(&core, FocusLastTab), select(4));
        core.select_tab(node, key(4)).unwrap();
        assert_eq!(navigate(&core, FocusFirstTab), select(3));
        assert_eq!(navigate(&core, forward), select(3));
    }
}

#[test]
fn zoom_routes_commands_by_live_scope_even_with_an_older_frame() {
    use FocusCommand::*;
    let tab_commands = [
        FocusNextTab,
        FocusPrevTab,
        FocusTabLeft,
        FocusTabRight,
        FocusFirstTab,
        FocusLastTab,
    ];
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let split = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([item(1), item(2)]), DockNode::pane(item(3))],
        )
        .unwrap();
        let drawer = RootId::const_new::<9>();
        let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, split))
            .with_edge_dock(
                EdgeDockSpec::new(
                    DockSide::Left,
                    DockRoot::new(drawer, DockNode::tabs([item(4), item(5)])),
                    180.,
                )
                .with_open(true),
            );
        let mut core =
            Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default())
                .unwrap();
        let before = solve_in(&core, MAIN_SURFACE, dir);
        let main = core.item_location(item(1)).unwrap().node;
        let bare = core.item_location(item(3)).unwrap().node;
        let side = core.item_location(item(4)).unwrap().node;
        let restore = Some(FocusIntent::Action(DockAction::Unzoom(MAIN_SURFACE)));
        let split = before.all_splitters().next().unwrap().id;
        let adjust = AdjustSplitter(split, SplitterAdjustment::Maximum);
        for zoom in [ZoomTarget::Node(side), ZoomTarget::Root(drawer)] {
            core.zoom(MAIN_SURFACE, zoom).unwrap();
            let frame = solve_in(&core, MAIN_SURFACE, dir);
            for layout in [&before, &frame] {
                let nav = FocusNavigator {
                    core: &core,
                    layout,
                };
                assert_eq!(nav.resolve(Some(main), ToggleZoom), restore);
                assert_eq!(nav.resolve(Some(main), adjust), None);
                for cmd in tab_commands.into_iter().chain([CloseFocused]) {
                    assert_eq!(nav.resolve(Some(main), cmd), None, "{cmd:?}");
                }
                assert_eq!(nav.resolve(Some(bare), CloseFocused), None);
                assert_eq!(
                    nav.resolve(Some(side), FocusNextTab),
                    Some(FocusIntent::Cycle(side, 1))
                );
                assert_eq!(
                    nav.resolve(Some(side), CloseFocused),
                    Some(FocusIntent::Action(DockAction::CloseTab(side, key(4))))
                );
            }
            core.unzoom(MAIN_SURFACE).unwrap();
        }
        for zoom in [ZoomTarget::Root(MAIN_ROOT), ZoomTarget::Node(bare)] {
            core.zoom(MAIN_SURFACE, zoom).unwrap();
            let nav = FocusNavigator {
                core: &core,
                layout: &before,
            };
            assert_eq!(
                nav.resolve(Some(bare), CloseFocused),
                Some(FocusIntent::Action(DockAction::Close(CloseScope::Item(
                    item(3)
                ))))
            );
            assert_eq!(nav.resolve(Some(side), CloseFocused), None);
            core.unzoom(MAIN_SURFACE).unwrap();
        }
        core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
        let zoomed = solve_in(&core, MAIN_SURFACE, dir);
        for layout in [&before, &zoomed] {
            let nav = FocusNavigator {
                core: &core,
                layout,
            };
            for cmd in tab_commands {
                assert_eq!(nav.resolve(Some(side), cmd), None);
            }
            assert_eq!(
                nav.resolve(Some(side), CloseFocused),
                Some(FocusIntent::Action(DockAction::Close(CloseScope::Item(
                    item(1)
                ))))
            );
        }
        let empty = core
            .solve(
                MAIN_SURFACE,
                LogicalRect::new(0., 0., 0., 0.).unwrap(),
                dir,
                &DefaultMetrics,
            )
            .unwrap();
        let nav = FocusNavigator {
            core: &core,
            layout: &empty,
        };
        assert_eq!(nav.resolve(Some(side), CloseFocused), None);
        assert_eq!(nav.resolve(Some(side), ToggleZoom), restore);
        core.unzoom(MAIN_SURFACE).unwrap();
        core.select_tab(main, key(2)).unwrap();
        let nav = FocusNavigator {
            core: &core,
            layout: &zoomed,
        };
        assert_eq!(nav.resolve(Some(side), CloseFocused), None);
        assert_eq!(nav.resolve(Some(main), CloseFocused), None);
    }
}

#[test]
fn reverse_region_cycle_moves_past_a_just_raised_frame() {
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut core = model();
        let r = LogicalRect::new(80., 90., 280., 200.).unwrap();
        let back = core
            .add_floating_item(item(8), MAIN_SURFACE, r, None)
            .unwrap();
        core.add_floating_item(item(9), MAIN_SURFACE, r, None)
            .unwrap();
        let frame = solve_in(&core, MAIN_SURFACE, dir);
        assert!(!frame.is_pane_focusable(item(8)));
        assert!(core.bring_floating_to_front(MAIN_SURFACE, back).unwrap());
        let focused = core.item_location(item(8)).unwrap().node;
        let nav = FocusNavigator {
            core: &core,
            layout: &frame,
        };
        assert!(matches!(
            nav.resolve(Some(focused), FocusCommand::FocusPrevRegion),
            Some(FocusIntent::FocusRegion {
                owner: SurfaceHitOwner::Main,
                ..
            })
        ));
    }
}

#[test]
fn rebuild_effects_only_focus_active_items_on_surviving_or_reopened_surfaces() {
    use dockspace_host::session::*;
    for state in [
        WindowSlotState::Ready,
        WindowSlotState::Closing,
        WindowSlotState::Opening,
    ] {
        let mut core = model();
        core.activate_item(item(1)).unwrap();
        core.activate_item(item(2)).unwrap();
        core.activate_item(item(6)).unwrap();
        let slot = ExistingWindowSlot {
            instance: SurfaceInstance(CHILD, 1),
            kind: SurfaceKind::PopOut,
            state,
            handle: DeliveredWindow {
                mount: (),
                title: None,
                title_item: None,
                placement: None,
            },
        };
        let mut plan = ReconcilePlan::diff(&core, [slot]);
        if state == WindowSlotState::Closing {
            plan.open.clear();
        }
        let mut queue = Vec::new();
        plan.rebuild_effects(&mut core, &mut queue);
        let focus = |surface, n| DockEffect::FocusItem {
            surface,
            item: item(n),
        };
        assert!(!queue.contains(&focus(MAIN_SURFACE, 1)));
        assert!(queue.contains(&focus(MAIN_SURFACE, 2)));
        assert_eq!(
            queue.contains(&DockEffect::CloseSurface { surface: CHILD }),
            state != WindowSlotState::Ready
        );
        assert_eq!(
            queue.contains(&focus(CHILD, 6)),
            state != WindowSlotState::Closing
        );
        if state == WindowSlotState::Opening {
            let open = queue
                .iter()
                .position(|e| matches!(e, DockEffect::OpenSurface { surface: CHILD, .. }))
                .unwrap();
            assert!(open < queue.iter().position(|e| *e == focus(CHILD, 6)).unwrap());
        }
    }
}

#[cfg(feature = "multiview")]
#[test]
fn tear_off_activation_obeys_the_final_window_plan() {
    use dockspace_host::session::*;
    let mut core = model();
    let tabs = core.item_location(item(1)).unwrap().node;
    core.begin_drag(
        DragSource::Tab { tabs, key: key(1) },
        LogicalPoint::ZERO,
        Some((300., 200.)),
    )
    .unwrap();
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        LogicalPoint::ZERO,
        bounds(),
        LayoutDirection::Ltr,
        std::time::Duration::ZERO,
    );
    update.desktop = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(-120., 80.).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: Vec::new(),
    });
    core.update_drag(&update, &DefaultMetrics).unwrap();
    let DragCommitOutcome::PoppedOut(surface) = core.commit_drag().unwrap() else {
        panic!("expected pop-out")
    };
    let mut queue = Vec::new();
    let mut plan = ReconcilePlan::<DeliveredWindow<'_, ()>>::diff(&core, []);
    let activate = DockEffect::ActivateSurface { surface };
    plan.rebuild_effects(&mut core.clone(), &mut queue);
    assert!(queue.contains(&activate));
    plan.open.retain(|&id| id != surface);
    plan.rebuild_effects(&mut core, &mut queue);
    assert!(!queue.contains(&activate));
}

#[test]
fn focus_navigator_rejects_closed_drawer_after_live_unzoom() {
    let dock = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<20>(),
            DockNode::tabs([item(2), item(3)]),
        ),
        220.,
    )
    .with_open(false);
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
    )
    .with_edge_dock(dock)])
    .unwrap();
    let mut core = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let dock_tabs = core.item_location(item(2)).unwrap().node;
    core.zoom(MAIN_SURFACE, ZoomTarget::Node(dock_tabs))
        .unwrap();
    let zoomed_layout = crate::solve(&core);
    core.unzoom(MAIN_SURFACE).unwrap();

    let nav = FocusNavigator {
        core: &core,
        layout: &zoomed_layout,
    };
    assert_eq!(nav.target(Some(dock_tabs)), None);
    assert_eq!(
        nav.resolve(Some(dock_tabs), FocusCommand::CloseFocused),
        None
    );
    assert_eq!(
        nav.resolve(Some(dock_tabs), FocusCommand::FocusNextTab),
        None
    );
}

#[test]
fn gesture_coordinator_retires_external_drag_after_cancel_all_gestures() {
    use dockspace_host::gesture::{GestureCoordinator, GesturePhase};
    let mut core = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1), item(2)])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut gestures = GestureCoordinator::default();
    gestures.begin_external_drag(&mut core);
    assert_eq!(gestures.phase(&core), GesturePhase::ExternalDrag);
    core.cancel_all_gestures();
    assert_eq!(gestures.phase(&core), GesturePhase::Idle);
    assert!(!gestures.has_active_gesture(&core));
}

#[test]
fn build_menu_rejects_tabs_moved_to_another_surface() {
    let mut core = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([item(1)]), DockNode::tabs([item(2)])],
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    )
    .unwrap();
    let moved_tabs = core.item_location(item(2)).unwrap().node;
    let stale = crate::solve(&core);
    core.pop_out(
        DragSource::Tab {
            tabs: moved_tabs,
            key: key(2),
        },
        None,
        None,
    )
    .unwrap();
    let opts = MenuOptions::default();
    let policy = DefaultMenuHostPolicy;
    assert_eq!(
        build_menu(
            &core,
            &stale,
            MenuTarget::TabList { tabs: moved_tabs },
            opts,
            &policy
        ),
        Vec::new()
    );
    assert_eq!(
        build_menu(
            &core,
            &stale,
            MenuTarget::TabContext {
                tabs: moved_tabs,
                key: key(2),
            },
            opts,
            &policy
        ),
        Vec::new()
    );
    assert_eq!(
        build_menu(
            &core,
            &stale,
            MenuTarget::PanelActions {
                node: moved_tabs,
                key: key(2),
            },
            opts,
            &policy
        ),
        Vec::new()
    );
}

#[cfg(feature = "chrome")]
#[test]
fn chrome_input_emits_redraw_when_stale_popup_selects_already_active_layout_tab() {
    use dockspace_chrome::{
        ChromeSurfaceState, OverflowPopup, PopupMenuRequest, PopupRowMeasurement, SurfaceHitOptions,
    };
    use dockspace_host::chrome_input::{
        ChromeEvent, ChromeInputConfig, ChromeInputStateMachine, ChromeIntent, PopupKey,
    };
    use dockspace_host::press::{Button, PointerSample};
    use dockspace_host::session::{HostSession, SessionStamp, SurfaceInstance};

    let mut core = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1), item(2)])),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = core.item_location(item(1)).unwrap().node;
    let initial = crate::solve(&core);
    let solved_tabs = initial.tabs(tabs).unwrap();
    let make_popup = || {
        let menu = PopupMenuRequest::new(
            solved_tabs.header_bounds.unwrap(),
            initial.bounds,
            &solved_tabs.members,
        )
        .direction(LayoutDirection::Ltr)
        .solve_with(|_| PopupRowMeasurement {
            closable: true,
            trailing_extent: 18.,
            ..PopupRowMeasurement::default()
        });
        OverflowPopup {
            node: tabs,
            frame: menu.bounds,
            menu,
        }
    };
    let mut state = ChromeSurfaceState::default();
    state.open_popup(make_popup());
    // Change selection in core & layout without calling state.update_popup.
    core.select_tab(tabs, key(2)).unwrap();
    let updated = crate::solve(&core);
    let stamp = SessionStamp {
        session: HostSession::default(),
        instance: SurfaceInstance(MAIN_SURFACE, 1),
    };
    let mut input = ChromeInputStateMachine::new(ChromeInputConfig::default());
    let mut out = Vec::new();
    input.handle(
        stamp,
        &mut state,
        &updated,
        SurfaceHitOptions::default(),
        ChromeEvent::Popup(PopupKey::Next),
        &mut out,
    );
    out.clear();
    input.handle(
        stamp,
        &mut state,
        &updated,
        SurfaceHitOptions::default(),
        ChromeEvent::Popup(PopupKey::Accept),
        &mut out,
    );
    assert_eq!(
        out,
        vec![ChromeIntent::Select(tabs, key(2)), ChromeIntent::Redraw]
    );

    // Also test pointer click on row 2 when popup is stale relative to layout.
    let popup2 = make_popup();
    let row2_center = popup2.menu.row(key(2)).unwrap().bounds.center();
    state.open_popup(popup2);
    out.clear();
    let p = PointerSample {
        point: row2_center,
        now: std::time::Duration::from_millis(10),
    };
    input.handle(
        stamp,
        &mut state,
        &updated,
        SurfaceHitOptions::default(),
        ChromeEvent::Down(Button::Primary, p, Some(1)),
        &mut out,
    );
    out.clear();
    input.handle(
        stamp,
        &mut state,
        &updated,
        SurfaceHitOptions::default(),
        ChromeEvent::Up(Button::Primary, p),
        &mut out,
    );
    assert_eq!(
        out,
        vec![ChromeIntent::Select(tabs, key(2)), ChromeIntent::Redraw]
    );
}
