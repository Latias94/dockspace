use super::*;
use dockspace::SurfaceHitOwner;
use dockspace_chrome::HeaderActionId;
use gpui_dockspace::a11y::{A11yActionOwner, A11yIdentity, A11yRole, A11yTree};

#[gpui::test]
fn tab_pinning_via_api_and_menus_suppresses_close_and_paints_pin_badges(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C]));
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let (_, alpha) = work.panel(A, "Alpha");
    let (_, beta) = work.panel(B, "Beta");
    let (_, gamma) = work.panel(C, "Gamma");
    let probe = ChromeProbe::default();
    let pin_events = Rc::new(RefCell::new(Vec::new()));
    let _sub = work.ui.update(|_, cx| {
        let pin_events = pin_events.clone();
        cx.subscribe(&work.ws, move |_, event, _| {
            if let DockEvent::TabPinnedChanged { node, tab, pinned } = *event {
                pin_events.borrow_mut().push((node, tab, pinned));
            }
        })
    });
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();

    let node = work.tabs(A);
    assert!(!work.read(|ws| ws.is_tab_pinned(node, C.into())));

    // Pin C via API: moves to leading prefix, emits event, idempotent on repeat.
    work.update(|ws, _, cx| {
        ws.pin_tab(node, C.into(), cx).unwrap();
        ws.set_tab_pinned(node, C.into(), true, cx).unwrap();
    });
    work.frame();
    assert!(work.read(|ws| ws.is_tab_pinned(node, C.into())));
    assert_eq!(*pin_events.borrow(), [(node, C.into(), true)]);
    let order: Vec<_> = work
        .read(|ws| ws.dockspace().tabs_members(node).unwrap())
        .into_iter()
        .map(|m| (m.key, m.pinned))
        .collect();
    assert_eq!(
        order,
        [(C.into(), true), (A.into(), false), (B.into(), false)]
    );

    // Pinned tab paints pin badge and suppresses close button even when selected & hovered.
    work.update(|ws, _, cx| {
        ws.select_tab(node, C.into(), cx).unwrap();
    });
    work.frame();
    let c_bounds = work.tab(C);
    work.ui
        .simulate_mouse_move(c_bounds.center(), None, Modifiers::none());
    probe.take();
    work.frame();
    let badge = work
        .ui
        .debug_bounds("dock-pinned-tab-badge")
        .expect("pinned tab paints pin badge");
    assert!(c_bounds.intersects(&badge));
    let painted_close_on_c = probe.take().into_iter().any(|event| {
        matches!(event, ChromePaint::Control(DockIcon::Close, at) if c_bounds.contains(&at))
    });
    assert!(
        !painted_close_on_c,
        "pinned tab must not paint a close button"
    );

    // Dirty pinned tab still paints pin badge without crashing or showing close button.
    gamma.dirty.set(true);
    work.frame();
    assert!(work.ui.debug_bounds("dock-pinned-tab-badge").is_some());
    gamma.dirty.set(false);

    // Middle-click and Ctrl+W do not close a pinned tab.
    work.ui
        .simulate_mouse_down(c_bounds.center(), MouseButton::Middle, Modifiers::none());
    work.ui
        .simulate_mouse_up(c_bounds.center(), MouseButton::Middle, Modifiers::none());
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    work.frame();
    assert!(work.read(|ws| ws.dockspace().is_item_open(C)));

    // Tab list menu shows pinned row badge while preserving selected row selector.
    let list_trigger = probe.control(DockIcon::ChevronsUpDown);
    work.click(list_trigger);
    work.frame();
    assert!(
        work.ui.debug_bounds("dock-selected-tab-row").is_some(),
        "selected pinned row keeps selected debug selector"
    );
    assert!(
        work.ui.debug_bounds("dock-pinned-tab-row-badge").is_some(),
        "pinned tab-list row renders pin badge"
    );
    work.ui.simulate_keystrokes("escape");
    work.frame();

    // Context menu Close All Tabs remains the last entry (`up enter`) and spares pinned tab C.
    let a_center = work.tab(A).center();
    work.ui
        .simulate_mouse_down(a_center, MouseButton::Right, Modifiers::none());
    work.frame();
    work.ui.simulate_keystrokes("up enter");
    work.frame();
    work.read(|ws| {
        assert!(ws.dockspace().is_item_open(C));
        assert!(!ws.dockspace().is_item_open(A));
        assert!(!ws.dockspace().is_item_open(B));
    });

    // Reset and test Pin Tab via context menu and Unpin Tab via panel actions menu.
    let _ = (alpha, beta);
    work.update(|ws, _, cx| ws.reset_layout(layout, cx).unwrap());
    work.frame();
    let node = work.tabs(A);
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Right, Modifiers::none());
    work.frame();
    work.ui.simulate_keystrokes("down enter");
    work.frame();
    assert!(
        work.read(|ws| ws.is_tab_pinned(node, B.into())),
        "first context menu item pins the tab"
    );

    work.update(|ws, _, cx| ws.select_tab(node, B.into(), cx).unwrap());
    work.frame();
    let actions_trigger = probe.control(DockIcon::Ellipsis);
    work.click(actions_trigger);
    work.frame();
    work.ui.simulate_keystrokes("down enter");
    work.frame();
    assert!(
        !work.read(|ws| ws.is_tab_pinned(node, B.into())),
        "first panel actions item unpins the pinned tab"
    );

    // Locked policy rejects pin_tab.
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.policy_mut().locked = true);
        assert!(matches!(
            ws.pin_tab(node, A.into(), cx),
            Err(dockspace::DockError::PolicyRejected(_))
        ));
    });
}

#[gpui::test]
fn focus_tab_navigation_respects_ltr_and_rtl_and_first_last(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.frame();

    // LTR: right advances A -> B -> C -> D -> A, left reverses.
    assert!(work.active(A));
    assert!(!work.update(|ws, _, cx| ws.focus_first_tab(MAIN_SURFACE, cx)));
    assert!(work.update(|ws, _, cx| ws.focus_tab_right(MAIN_SURFACE, cx)));
    assert!(work.active(B));
    assert!(work.update(|ws, _, cx| ws.focus_tab_right(MAIN_SURFACE, cx)));
    assert!(work.active(C));
    assert!(work.update(|ws, _, cx| ws.focus_last_tab(MAIN_SURFACE, cx)));
    assert!(work.active(D));
    assert!(!work.update(|ws, _, cx| ws.focus_last_tab(MAIN_SURFACE, cx)));
    assert!(work.update(|ws, _, cx| ws.focus_tab_right(MAIN_SURFACE, cx)));
    assert!(work.active(A));
    assert!(work.update(|ws, _, cx| ws.focus_tab_left(MAIN_SURFACE, cx)));
    assert!(work.active(D));
    assert!(work.update(|ws, _, cx| ws.focus_first_tab(MAIN_SURFACE, cx)));
    assert!(work.active(A));

    // RTL: physical left advances logically A -> B -> C -> D; physical right moves back.
    work.update(|ws, _, cx| ws.set_direction(LayoutDirection::Rtl, cx));
    work.frame();
    assert!(work.active(A));
    assert!(work.update(|ws, _, cx| ws.focus_tab_left(MAIN_SURFACE, cx)));
    assert!(work.active(B));
    assert!(work.update(|ws, _, cx| ws.focus_tab_left(MAIN_SURFACE, cx)));
    assert!(work.active(C));
    assert!(work.update(|ws, _, cx| ws.focus_tab_right(MAIN_SURFACE, cx)));
    assert!(work.active(B));
    assert!(work.update(|ws, _, cx| ws.focus_last_tab(MAIN_SURFACE, cx)));
    assert!(work.active(D));
    assert!(work.update(|ws, _, cx| ws.focus_first_tab(MAIN_SURFACE, cx)));
    assert!(work.active(A));
}

#[gpui::test]
fn focus_region_navigation_cycles_main_drawer_and_raises_floating_via_api_and_f6(
    cx: &mut TestAppContext,
) {
    // Single-region surface has nowhere to cycle.
    let mut single = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    single.frame();
    assert!(!single.update(|ws, _, cx| ws.focus_next_region(MAIN_SURFACE, cx)));
    assert!(!single.update(|ws, _, cx| ws.focus_prev_region(MAIN_SURFACE, cx)));

    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A]))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([B])),
                180.0,
            )
            .with_open(true),
        )
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(C)),
            rect(260.0, 40.0, 220.0, 160.0),
        ))
        .with_floating(FloatingSpec::new(
            OTHER_FLOAT,
            DockRoot::new(RootId::const_new::<4>(), DockNode::pane(D)),
            rect(520.0, 40.0, 220.0, 160.0),
        ))])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (panel_a, _) = work.panel(A, "Main");
    let (panel_b, _) = work.panel(B, "Drawer");
    let (panel_c, _) = work.panel(C, "Float One");
    let (panel_d, _) = work.panel(D, "Float Two");
    work.ui.update(|window, _| window.activate_window());
    work.frame();

    let main_node = work.tabs(A);
    let drawer_node = work.tabs(B);
    let float1_node = work.read(|ws| ws.dockspace().item_location(C).unwrap().node);
    let float2_node = work.read(|ws| ws.dockspace().item_location(D).unwrap().node);

    // Focus Main panel via click, then cycle forward: Main -> Drawer -> back float (raised to front) -> Main.
    let a_center = work.tab(A).center();
    work.click(a_center);
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(main_node)
    );
    assert_eq!(
        work.layout().contained.last().map(|f| f.id),
        Some(OTHER_FLOAT)
    );

    assert!(work.update(|ws, _, cx| ws.focus_next_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(drawer_node)
    );

    assert!(work.update(|ws, _, cx| ws.focus_next_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(float1_node)
    );
    assert_eq!(
        work.layout().contained.last().map(|f| f.id),
        Some(FLOAT),
        "focusing a non-frontmost floating region raises it to front"
    );

    // Since FLOAT is now frontmost (last region), next wraps back to Main.
    assert!(work.update(|ws, _, cx| ws.focus_next_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(main_node)
    );

    // Stepping backward from Main reaches frontmost FLOAT, then OTHER_FLOAT (raising it to front).
    assert!(work.update(|ws, _, cx| ws.focus_prev_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(float1_node)
    );
    assert!(work.update(|ws, _, cx| ws.focus_prev_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(float2_node)
    );
    assert_eq!(
        work.layout().contained.last().map(|f| f.id),
        Some(OTHER_FLOAT),
        "reverse region cycle raises the newly focused floating frame"
    );

    // Exercise live F6 / Shift+F6 shortcuts while a panel owns GPUI focus.
    work.ui.update(|window, cx| {
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    work.ui.simulate_keystrokes("f6");
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(drawer_node)
    );
    assert!(
        work.ui
            .update(|window, cx| panel_b.read(cx).focus.is_focused(window)),
        "F6 moves GPUI focus into the drawer panel"
    );

    work.ui.simulate_keystrokes("shift-f6");
    work.frame();
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(main_node)
    );
    assert!(
        work.ui
            .update(|window, cx| panel_a.read(cx).focus.is_focused(window))
    );
    let _ = (panel_c, panel_d);
}

#[gpui::test]
fn a11y_tree_into_projects_surface_regions_pinned_tabs_floating_actions_and_reuses_arena(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A, B]))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([C])),
                180.0,
            )
            .with_open(true),
        )
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(D)),
            rect(260.0, 60.0, 260.0, 180.0),
        ))])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let node = work.tabs(A);

    // Unknown surface returns false and clears any stale tree contents.
    let mut tree = A11yTree::new();
    assert!(!work.read(|ws| ws.a11y_tree_into(POP_OUT, &mut tree)));
    assert!(tree.is_empty());

    work.update(|ws, _, cx| ws.pin_tab(node, A.into(), cx).unwrap());
    work.frame();

    assert!(work.read(|ws| ws.a11y_tree_into(MAIN_SURFACE, &mut tree)));
    let root_idx = tree.root.expect("surface root node");
    assert_eq!(tree.get(root_idx).unwrap().role, A11yRole::Surface);
    assert_eq!(
        tree.get(root_idx).unwrap().id,
        A11yIdentity::Surface(MAIN_SURFACE)
    );
    assert!(
        tree.find(A11yIdentity::Region(SurfaceHitOwner::Main))
            .is_some()
    );
    assert!(
        tree.find(A11yIdentity::Region(SurfaceHitOwner::DockedEdge(
            RootId::const_new::<2>()
        )))
        .is_some()
    );
    assert!(
        tree.find(A11yIdentity::Region(SurfaceHitOwner::Floating(FLOAT)))
            .is_some()
    );
    assert!(tree.find(A11yIdentity::TabList(node)).is_some());

    let pinned_a = tree
        .get(tree.find(A11yIdentity::Tab(node, A.into())).unwrap())
        .unwrap();
    assert_eq!(pinned_a.role, A11yRole::Tab);
    assert!(pinned_a.state.pinned);
    assert!(
        tree.find(A11yIdentity::TabCloseButton(node, A.into()))
            .is_none()
    );

    let unpinned_b = tree
        .get(tree.find(A11yIdentity::Tab(node, B.into())).unwrap())
        .unwrap();
    assert!(!unpinned_b.state.pinned);
    assert!(
        tree.find(A11yIdentity::TabCloseButton(node, B.into()))
            .is_some()
    );

    assert!(tree.find(A11yIdentity::FloatingTitleBar(FLOAT)).is_some());
    assert!(
        tree.find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(FLOAT),
            HeaderActionId::Close,
        ))
        .is_some()
    );

    // Unpin A and re-project into the same A11yTree instance.
    let cap_before = tree.nodes.capacity();
    work.update(|ws, _, cx| ws.unpin_tab(node, A.into(), cx).unwrap());
    work.frame();
    assert!(work.read(|ws| ws.a11y_tree_into(MAIN_SURFACE, &mut tree)));
    assert!(tree.nodes.capacity() >= cap_before);
    let unpinned_a = tree
        .get(tree.find(A11yIdentity::Tab(node, A.into())).unwrap())
        .unwrap();
    assert!(!unpinned_a.state.pinned);
    assert!(
        tree.find(A11yIdentity::TabCloseButton(node, A.into()))
            .is_some()
    );

    // Calling on an unknown surface clears the reused arena cleanly.
    assert!(!work.read(|ws| ws.a11y_tree_into(POP_OUT, &mut tree)));
    assert!(tree.is_empty());
}

#[gpui::test]
fn unplaced_rebound_pop_out_suppresses_stale_baseline_until_resized(cx: &mut TestAppContext) {
    let initial = placement(20.0, 440.0);
    let mut work = Fixture::new(cx, with_pop_out("Initial", initial), DockPolicy::default());
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);

    let unplaced = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B])),
        ),
    ])
    .unwrap();
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(unplaced), cx).unwrap());
    work.ui.run_until_parked();
    frame(&mut pop);

    // Unchanged window geometry must not be re-recorded onto an unplaced surface.
    work.read(|ws| {
        assert_eq!(ws.dockspace().surface_viewport_placement(POP_OUT), None);
        assert!(ws.desired_placement(POP_OUT).is_none());
        assert!(ws.applied_placement_version(POP_OUT).is_none());
    });

    // Once the user actually resizes the window, the new geometry is recorded.
    pop.simulate_resize(size(px(530.0), px(390.0)));
    pop.run_until_parked();
    let recorded = work
        .read(|ws| ws.dockspace().surface_viewport_placement(POP_OUT))
        .expect("actual resize records placement");
    assert_eq!(recorded.bounds.size().width(), 530.0);
}

#[test]
fn chrome_enums_are_reexported_from_dockspace_chrome() {
    let p: gpui_dockspace::TabIndicatorPlacement = dockspace_chrome::TabIndicatorPlacement::Bottom;
    let s: gpui_dockspace::TabIndicatorScope = dockspace_chrome::TabIndicatorScope::TabBar;
    let shape: gpui_dockspace::TabShape = dockspace_chrome::TabShape::Pill;
    assert_eq!(p, dockspace_chrome::TabIndicatorPlacement::Bottom);
    assert_eq!(s, dockspace_chrome::TabIndicatorScope::TabBar);
    assert_eq!(shape, dockspace_chrome::TabShape::Pill);
}

#[cfg(feature = "serde")]
#[test]
fn skin_labels_serde_defaults_pin_labels_and_parses_css_hex_colors() {
    use gpui_dockspace::{DockSkinLabels, DockStylePatch};

    // Existing JSON without pin_tab/unpin_tab deserializes cleanly with English defaults.
    let legacy: DockSkinLabels = serde_json::from_str(r#"{"close":"Dismiss"}"#).unwrap();
    assert_eq!(legacy.close.as_ref(), "Dismiss");
    assert_eq!(legacy.pin_tab.as_ref(), "Pin Tab");
    assert_eq!(legacy.unpin_tab.as_ref(), "Unpin Tab");

    // Patch overrides pin_tab / unpin_tab and accepts 3/4/6/8-digit CSS hex colors.
    let patch: DockStylePatch = serde_json::from_str(
        r##"{"theme":{"tabs":{"hover_bg":"#0f8","active_bg":"#11223380"}},"labels":{"pin_tab":"Stick","unpin_tab":"Unstick"}}"##,
    )
    .unwrap();
    let styled = DockStyle::dark().with_patch(&patch);
    assert_eq!(styled.labels.pin_tab.as_ref(), "Stick");
    assert_eq!(styled.labels.unpin_tab.as_ref(), "Unstick");
    assert_eq!(
        styled.theme.tabs.hover_bg,
        gpui::Hsla::from(gpui::rgb(0x00_ff_88))
    );
    assert!((styled.theme.tabs.active_bg.a - (0x80 as f32 / 255.0)).abs() < 0.005);

    // Invalid CSS hex is rejected cleanly.
    assert!(
        serde_json::from_str::<DockStylePatch>(r##"{"theme":{"tabs":{"hover_bg":"#zzzzzz"}}}"##)
            .is_err()
    );
}
