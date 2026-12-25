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

#[gpui::test]
fn consecutive_same_frame_tab_focus_commands_advance_without_prepaint(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.frame();
    let node = work.tabs(A);

    // LTR: two focus_tab_right calls in a single update turn advance A -> B -> C,
    // and focus_tab_right then focus_tab_left advances and returns cleanly.
    work.update(|ws, _, cx| {
        assert_eq!(ws.dockspace().selected_tab(node), Some(A.into()));
        assert!(ws.focus_tab_right(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
        assert!(ws.focus_tab_right(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(C.into()));
        assert!(ws.focus_tab_left(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
        assert!(ws.focus_tab_left(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(A.into()));
        assert!(ws.focus_tab_right(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
        assert!(ws.focus_tab_left(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(A.into()));
        assert!(ws.focus_last_tab(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(D.into()));
        assert!(ws.focus_first_tab(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(A.into()));
    });

    // RTL: consecutive same-turn focus_tab_left calls advance logically A -> B -> C.
    work.update(|ws, _, cx| ws.set_direction(LayoutDirection::Rtl, cx));
    work.frame();
    work.update(|ws, _, cx| {
        assert!(ws.focus_tab_left(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
        assert!(ws.focus_tab_left(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(C.into()));
        assert!(ws.focus_tab_right(MAIN_SURFACE, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
    });
}

#[gpui::test]
fn consecutive_unplaced_pop_out_rebinds_preserve_suppressed_baseline(cx: &mut TestAppContext) {
    let initial = placement(20.0, 440.0);
    let mut work = Fixture::new(cx, with_pop_out("Initial", initial), DockPolicy::default());
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);

    let unplaced = |item| {
        DockLayout::new([
            main_surface(DockNode::central_tabs([A])),
            DockSurface::new(
                POP_OUT,
                DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([item])),
            ),
        ])
        .unwrap()
    };

    // First unplaced rebind suppresses the initial baseline.
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(unplaced(B)), cx).unwrap());
    work.ui.run_until_parked();
    frame(&mut pop);
    work.read(|ws| {
        assert_eq!(ws.dockspace().surface_viewport_placement(POP_OUT), None);
    });

    // Second consecutive unplaced rebind must preserve the suppressed baseline rather than
    // re-recording the unchanged window geometry on render / observe_placement.
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(unplaced(C)), cx).unwrap());
    work.ui.run_until_parked();
    frame(&mut pop);
    work.read(|ws| {
        assert_eq!(ws.dockspace().surface_viewport_placement(POP_OUT), None);
        assert!(ws.desired_placement(POP_OUT).is_none());
        assert!(ws.applied_placement_version(POP_OUT).is_none());
    });

    // Two back-to-back unplaced rebinds in the same turn also keep the baseline suppressed.
    work.update(|ws, _, cx| {
        ws.replace_dockspace(new_core(unplaced(D)), cx).unwrap();
        ws.replace_dockspace(new_core(unplaced(E)), cx).unwrap();
    });
    work.ui.run_until_parked();
    frame(&mut pop);
    work.read(|ws| {
        assert_eq!(ws.dockspace().surface_viewport_placement(POP_OUT), None);
    });

    // An actual resize clears suppression and records the new placement.
    pop.simulate_resize(size(px(540.0), px(390.0)));
    pop.run_until_parked();
    let recorded = work
        .read(|ws| ws.dockspace().surface_viewport_placement(POP_OUT))
        .expect("actual resize records placement after consecutive unplaced rebinds");
    assert_eq!(recorded.bounds.size().width(), 540.0);
}

#[gpui::test]
fn raising_occluded_background_float_focuses_panel_after_post_raise_frame(cx: &mut TestAppContext) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A]))
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([B, C])),
            rect(200.0, 40.0, 260.0, 220.0),
        ))
        .with_floating(FloatingSpec::new(
            OTHER_FLOAT,
            DockRoot::new(RootId::const_new::<4>(), DockNode::pane(D)),
            rect(200.0, 100.0, 260.0, 180.0),
        ))])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (panel_a, _) = work.panel(A, "Main");
    let (panel_b, _) = work.panel(B, "Float One Primary");
    let (_, _) = work.panel(C, "Float One Secondary");
    let (_, _) = work.panel(D, "Float Two");
    work.ui.update(|window, _| window.activate_window());
    work.frame();

    let float1_tabs = work.tabs(B);
    let pre_layout = work.layout();
    assert!(
        pre_layout.is_tabs_focusable(float1_tabs),
        "Float1 tab header must be visible so Float1 is a focusable region"
    );
    assert!(
        !pre_layout.is_pane_content_visible(B),
        "Float1 pane content must be occluded by Float2 prior to raise"
    );

    // F6 from Main raises Float1 and focuses panel B's FocusHandle after post-raise prepaint.
    work.ui.update(|window, cx| {
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    work.ui.simulate_keystrokes("f6");
    work.frame();
    assert_eq!(work.layout().contained.last().map(|f| f.id), Some(FLOAT));
    assert!(work.layout().is_pane_content_visible(B));
    assert!(
        work.ui
            .update(|window, cx| panel_b.read(cx).focus.is_focused(window)),
        "F6 must focus panel B after raising an occluded background float"
    );

    // Put Float2 back in front so Float1's content is occluded again, refocus Main so
    // DockWorkspace::focused_node is Main, then test the focus_next_region API.
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.bring_floating_to_front(MAIN_SURFACE, OTHER_FLOAT)
        })
        .unwrap();
    });
    work.frame();
    let a_center = work.tab(A).center();
    work.click(a_center);
    work.ui.update(|window, cx| {
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    assert!(!work.layout().is_pane_content_visible(B));

    assert!(work.update(|ws, _, cx| ws.focus_next_region(MAIN_SURFACE, cx)));
    work.frame();
    assert_eq!(work.layout().contained.last().map(|f| f.id), Some(FLOAT));
    assert!(
        work.ui
            .update(|window, cx| panel_b.read(cx).focus.is_focused(window)),
        "focus_next_region must focus panel B after raising an occluded background float"
    );
}

#[gpui::test]
fn shortcuts_are_suppressed_while_modal_prompt_is_active(cx: &mut TestAppContext) {
    struct TestPrompt {
        focus: FocusHandle,
    }
    impl gpui::EventEmitter<gpui::PromptResponse> for TestPrompt {}
    impl gpui::Focusable for TestPrompt {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }
    impl Render for TestPrompt {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().id("test-modal-prompt").track_focus(&self.focus)
        }
    }

    let prompt_entity: Rc<RefCell<Option<Entity<TestPrompt>>>> = Rc::new(RefCell::new(None));
    let prompt_slot = prompt_entity.clone();
    cx.update(|cx| {
        cx.set_prompt_builder(move |_, _, _, _, handle, window, cx| {
            let view = cx.new(|cx| TestPrompt {
                focus: cx.focus_handle(),
            });
            *prompt_slot.borrow_mut() = Some(view.clone());
            handle.with_view(view, window, cx)
        });
    });

    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(C)),
            rect(320.0, 60.0, 220.0, 160.0),
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (panel_a, _) = work.panel(A, "Alpha");
    let (_, _) = work.panel(B, "Beta");
    let (_, _) = work.panel(C, "Float");
    work.ui.update(|window, cx| {
        window.activate_window();
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    let main_node = work.tabs(A);

    let prompt = work.ui.update(|window, cx| {
        window.prompt(
            gpui::PromptLevel::Info,
            "Confirm action",
            None,
            &["OK", "Cancel"],
            cx,
        )
    });
    // Refocus panel A so focused_within_surface is true while the modal prompt is active,
    // ensuring window.has_active_prompt() itself is what suppresses the shortcuts.
    work.ui.update(|window, cx| {
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    assert!(work.ui.update(|window, _| window.has_active_prompt()));

    // None of F6, Ctrl+Tab, or Ctrl/Cmd+W may fire while a modal prompt is active.
    work.ui.simulate_keystrokes("f6");
    work.ui.simulate_keystrokes("ctrl-tab");
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    work.frame();

    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
    assert!(work.active(A));
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(main_node)
    );

    // Dismiss the in-window prompt and verify shortcuts resume working.
    let view = prompt_entity.borrow_mut().take().expect("prompt view");
    work.ui.update(|_, cx| {
        view.update(cx, |_, cx| cx.emit(gpui::PromptResponse(1)));
    });
    drop(prompt);
    work.frame();
    assert!(!work.ui.update(|window, _| window.has_active_prompt()));
    work.ui.update(|window, cx| {
        let focus = panel_a.read(cx).focus.clone();
        focus.focus(window, cx);
    });
    work.frame();
    work.ui.simulate_keystrokes("ctrl-tab");
    work.frame();
    assert!(work.active(B));
}

#[gpui::test]
fn menu_close_actions_are_disabled_while_primary_close_is_pending(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(A));
    let (_, _) = work.panel(A, "Guarded");
    let (_, _) = work.panel(B, "Immediate");
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();

    assert!(
        !work.update(DockWorkspace::request_primary_window_close),
        "guarded panel keeps primary window open with pending close confirmation"
    );
    work.frame();
    let plans = work.read(DockWorkspace::pending_close_plans);
    assert_eq!(plans.len(), 1);
    let token = plans[0].pending_items[0].token;

    let popup_bg = work.read(|ws| ws.theme().popups.bg);

    // Tab list menu must not paint any close button inside the popup while primary close is pending.
    let list_trigger = probe.control(DockIcon::ChevronsUpDown);
    probe.take();
    work.click(list_trigger);
    let popup_bounds = work.ui.update(|window, _| {
        let scale = window.scale_factor();
        let quad = window
            .painted_quads()
            .into_iter()
            .find(|quad| quad.background == popup_bg.into())
            .expect("tab list popup painted");
        Bounds::new(
            point(
                px(quad.bounds.origin.x.as_f32() / scale),
                px(quad.bounds.origin.y.as_f32() / scale),
            ),
            size(
                px(quad.bounds.size.width.as_f32() / scale),
                px(quad.bounds.size.height.as_f32() / scale),
            ),
        )
    });
    let painted_popup_close = probe.take().into_iter().any(|event| {
        matches!(event, ChromePaint::Control(DockIcon::Close, at) if popup_bounds.contains(&at))
    });
    assert!(
        !painted_popup_close,
        "tab list popup must omit close buttons while primary close is pending"
    );
    work.ui.simulate_keystrokes("escape");
    work.frame();

    // Context menu on B must disable Close entries: clicking the bottom row (`Close All Tabs`)
    // must be a no-op and leave B open and the primary close token still pending.
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Right, Modifiers::none());
    work.frame();
    let context_bounds = work.ui.update(|window, _| {
        let scale = window.scale_factor();
        let quad = window
            .painted_quads()
            .into_iter()
            .find(|quad| quad.background == popup_bg.into())
            .expect("context menu popup must be painted");
        Bounds::new(
            point(
                px(quad.bounds.origin.x.as_f32() / scale),
                px(quad.bounds.origin.y.as_f32() / scale),
            ),
            size(
                px(quad.bounds.size.width.as_f32() / scale),
                px(quad.bounds.size.height.as_f32() / scale),
            ),
        )
    });
    let close_all_row = point(
        context_bounds.center().x,
        context_bounds.bottom() - px(14.0),
    );
    work.click(close_all_row);
    assert!(
        work.read(|ws| ws.dockspace().is_item_open(B)),
        "disabled Close All Tabs row must not close B while primary close is pending"
    );
    work.ui.simulate_keystrokes("escape");
    work.frame();

    // Once primary close is vetoed, Close All Tabs in B's context menu works again.
    work.update(|ws, _, cx| {
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Veto, cx),
            CloseResolution::Cancelled { .. }
        ));
    });
    work.frame();
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Right, Modifiers::none());
    work.frame();
    work.ui.simulate_keystrokes("up enter");
    work.frame();
    assert!(
        !work.read(|ws| ws.dockspace().is_item_open(B)),
        "after vetoing primary close, Close All Tabs in context menu closes B"
    );
}

#[gpui::test]
fn dirty_pinned_tab_renders_both_dirty_dot_and_pin_badge_without_close_button_extent(
    cx: &mut TestAppContext,
) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
        let (_, alpha) = work.panel(A, "Pinned Draft");
        alpha.dirty.set(true);
        let node = work.tabs(A);
        work.update(|ws, _, cx| {
            ws.set_direction(direction, cx);
            ws.pin_tab(node, A.into(), cx).unwrap();
            ws.customize_style(
                |style| {
                    style.metrics.tab_strip.close_button_extent = 0.0;
                },
                cx,
            );
        });
        work.frame();

        let tab_bounds = work.tab(A);
        let badge = work
            .ui
            .debug_bounds("dock-pinned-tab-badge")
            .expect("dirty pinned tab must still paint pin badge when close_button_extent == 0");
        assert!(tab_bounds.intersects(&badge));

        let color = work.read(|ws| ws.theme().tabs.dirty_dot);
        let dot_bounds = work.ui.update(|window, _| {
            let scale = window.scale_factor();
            let dot = window
                .painted_quads()
                .into_iter()
                .find(|quad| {
                    quad.background == color.into()
                        && quad.bounds.size.width == px(4.0).scale(scale)
                })
                .expect("dirty pinned tab must paint dirty dot when close_button_extent == 0");
            assert!(dot.content_mask.bounds.contains(&dot.bounds.center()));
            Bounds::new(
                point(
                    px(dot.bounds.origin.x.as_f32() / scale),
                    px(dot.bounds.origin.y.as_f32() / scale),
                ),
                size(
                    px(dot.bounds.size.width.as_f32() / scale),
                    px(dot.bounds.size.height.as_f32() / scale),
                ),
            )
        });
        assert!(tab_bounds.contains(&dot_bounds.center()));
        assert!(
            !dot_bounds.intersects(&badge),
            "dirty dot and pin badge must not overlap: dot={dot_bounds:?} badge={badge:?}"
        );
        assert_eq!(
            dot_bounds.center().x < badge.center().x,
            direction == LayoutDirection::Ltr,
            "dirty dot sits inward of pin badge in {direction:?}"
        );
    }
}

#[gpui::test]
fn a11y_tree_into_rejects_closing_pop_out_slot_and_clears_output(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        with_pop_out("PopOut", placement(20.0, 440.0)),
        DockPolicy::default(),
    );
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);

    let mut tree = A11yTree::new();
    assert!(work.read(|ws| ws.a11y_tree_into(POP_OUT, &mut tree)));
    assert!(!tree.is_empty());

    // Mark the pop-out window slot closing without yet pumping deferred window removal.
    work.update(|ws, _, cx| {
        ws.close_all_pop_out_windows(cx);
        assert!(!ws.a11y_tree_into(POP_OUT, &mut tree));
        assert!(tree.is_empty());
    });
}

#[gpui::test]
fn middle_click_on_pinned_tab_does_not_intercept_or_stop_propagation(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(A, "Alpha");
    work.panel(B, "Beta");
    work.panel(C, "Gamma");
    let node = work.tabs(A);
    work.update(|ws, _, cx| ws.pin_tab(node, C.into(), cx).unwrap());
    work.frame();

    // Middle-clicking pinned tab C must not close it and must allow propagation to Root.
    let c_center = work.tab(C).center();
    work.middle_clicks.set(0);
    work.ui
        .simulate_mouse_down(c_center, MouseButton::Middle, Modifiers::none());
    work.ui
        .simulate_mouse_up(c_center, MouseButton::Middle, Modifiers::none());
    work.frame();
    assert!(work.read(|ws| ws.dockspace().is_item_open(C)));
    assert_eq!(
        work.middle_clicks.get(),
        1,
        "middle-clicking a pinned tab must not stop event propagation"
    );

    // Middle-clicking unpinned tab B still closes B and stops propagation.
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Middle, Modifiers::none());
    work.ui
        .simulate_mouse_up(b_center, MouseButton::Middle, Modifiers::none());
    work.frame();
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
    assert_eq!(
        work.middle_clicks.get(),
        1,
        "middle-clicking an unpinned tab still stops event propagation"
    );
}

#[gpui::test]
fn floating_grip_menu_omits_zoom_section_preserving_pop_out_as_first_item(cx: &mut TestAppContext) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(B)),
            rect(120.0, 80.0, 260.0, 180.0),
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(A, "Main");
    work.panel(B, "Floating");
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();

    let grip = probe
        .take()
        .into_iter()
        .find_map(|paint| match paint {
            ChromePaint::Grip(bounds) => Some(bounds),
            _ => None,
        })
        .expect("floating grip bounds");
    work.ui
        .simulate_mouse_down(grip.center(), MouseButton::Right, Modifiers::none());
    work.ui
        .simulate_mouse_up(grip.center(), MouseButton::Right, Modifiers::none());
    work.frame();
    // First entry in FloatingGrip menu must be Pop Out (not Zoom), moving B to a pop-out window.
    work.ui.simulate_keystrokes("down enter");
    work.frame();
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        None,
        "floating menu must not include Zoom when floating_includes_zoom is false"
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().surfaces().len()),
        2,
        "first entry in floating menu popped the frame out to a second surface"
    );
}

#[gpui::test]
fn active_tab_zoom_ignores_inactive_and_hidden_siblings_and_context_zoom_selects_target_tab(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, alpha) = work.panel(A, "Alpha");
    let (_, beta) = work.panel(B, "Beta");
    let (_, gamma) = work.panel(C, "Gamma");
    let (_, delta) = work.panel(D, "Delta");
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));

    // Mark inactive sibling C and hidden sibling D as non-zoomable.
    gamma.zoom_disabled.set(true);
    delta.zoom_disabled.set(true);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.set_item_visibility(D, false))
            .unwrap();
    });
    work.frame();

    let node = work.tabs(A);
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(A.into())
    );

    // Active zoomable tab A must remain zoomable even though inactive C and hidden D are not.
    probe.take();
    work.frame();
    let max_at = probe.control(DockIcon::Maximize);
    work.click(max_at);
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        Some(ZoomTarget::Node(node))
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(A.into())
    );

    // Unzoom via Minimize control.
    probe.take();
    work.frame();
    let min_at = probe.control(DockIcon::Minimize);
    work.click(min_at);
    assert_eq!(work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)), None);

    // Right-clicking unselected zoomable tab B and invoking Zoom selects B and zooms the container.
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Right, Modifiers::none());
    work.frame();
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(A.into()),
        "opening context menu on unselected tab B must not pre-select B"
    );
    // Layout section rows: Pin Tab, Split Right, Split Down, Zoom (4th item).
    work.ui.simulate_keystrokes("down down down down enter");
    work.frame();
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(B.into()),
        "ZoomTab context action must select B"
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        Some(ZoomTarget::Node(node)),
        "ZoomTab context action must zoom the container"
    );
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(node),
        "ZoomTab context action must focus the zoomed container"
    );

    // Unzoom and switch back to A, then verify right-clicking unselected non-zoomable C disables Zoom.
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.unzoom(MAIN_SURFACE)).unwrap();
        ws.select_tab(node, A.into(), cx).unwrap();
    });
    work.frame();
    let popup_bg = work.read(|ws| ws.theme().popups.bg);
    let c_center = work.tab(C).center();
    work.ui
        .simulate_mouse_down(c_center, MouseButton::Right, Modifiers::none());
    work.frame();
    let context_bounds = work.ui.update(|window, _| {
        let scale = window.scale_factor();
        let quad = window
            .painted_quads()
            .into_iter()
            .find(|quad| quad.background == popup_bg.into())
            .expect("context menu popup must be painted");
        Bounds::new(
            point(
                px(quad.bounds.origin.x.as_f32() / scale),
                px(quad.bounds.origin.y.as_f32() / scale),
            ),
            size(
                px(quad.bounds.size.width.as_f32() / scale),
                px(quad.bounds.size.height.as_f32() / scale),
            ),
        )
    });
    // Row 0 = Pin Tab, Row 1 = Split Right, Row 2 = Split Down, Row 3 = Zoom (inset 5px, row 28px).
    let zoom_row_at = point(
        context_bounds.center().x,
        context_bounds.top() + px(5.0 + 3.0 * 28.0 + 14.0),
    );
    work.click(zoom_row_at);
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        None,
        "disabled Zoom row on non-zoomable tab C must not zoom"
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(A.into()),
        "disabled Zoom row on non-zoomable tab C must leave selection unchanged"
    );
    work.ui.simulate_keystrokes("escape");
    work.frame();

    // Disable zoom on active tab A while keeping B zoomable: header Maximize disappears,
    // yet right-clicking unselected zoomable B still allows ZoomTab.
    alpha.zoom_disabled.set(true);
    assert!(!beta.zoom_disabled.get());
    probe.take();
    work.frame();
    assert!(
        !probe
            .take()
            .into_iter()
            .any(|paint| matches!(paint, ChromePaint::Control(DockIcon::Maximize, _))),
        "tab bar must omit Maximize when active tab A is non-zoomable"
    );
    let b_center = work.tab(B).center();
    work.ui
        .simulate_mouse_down(b_center, MouseButton::Right, Modifiers::none());
    work.frame();
    work.ui.simulate_keystrokes("down down down down enter");
    work.frame();
    assert_eq!(
        work.read(|ws| ws.dockspace().selected_tab(node)),
        Some(B.into())
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        Some(ZoomTarget::Node(node))
    );
}

#[gpui::test]
fn contained_floating_tab_bar_on_pop_out_omits_dock_pop_out_back(cx: &mut TestAppContext) {
    let contains = |bounds: LogicalRect, at: Point<Pixels>| {
        let x = f64::from(at.x);
        let y = f64::from(at.y);
        x >= bounds.x() && x <= bounds.max().x() && y >= bounds.y() && y <= bounds.max().y()
    };

    // Case 1: Pop-out with a main tab bar AND a contained floating frame with its own tab bar.
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B])),
        )
        .with_viewport_placement(placement(20.0, 560.0))
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<21>(), DockNode::tabs([C, D])),
            rect(60.0, 120.0, 320.0, 200.0),
        )),
    ])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(A, "Main");
    work.panel(B, "PopOut Main");
    work.panel(C, "Float Tab 1");
    work.panel(D, "Float Tab 2");
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.ui.run_until_parked();

    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    probe.take();
    frame(&mut pop);
    let dock_backs: Vec<Point<Pixels>> = probe
        .take()
        .into_iter()
        .filter_map(|event| match event {
            ChromePaint::Control(DockIcon::DockBack, at) => Some(at),
            _ => None,
        })
        .collect();

    let pop_layout = work.read(|ws| ws.last_layout(POP_OUT).unwrap().clone());
    let main_tabs = work.tabs(B);
    let float_tabs = work.tabs(C);
    let main_header = pop_layout.tabs(main_tabs).unwrap().header_bounds.unwrap();
    let float_header = pop_layout.tabs(float_tabs).unwrap().header_bounds.unwrap();
    let float_title = pop_layout
        .floating(FLOAT)
        .unwrap()
        .visible_title_bounds()
        .unwrap();

    assert!(
        dock_backs.iter().any(|&at| contains(main_header, at)),
        "pop-out main tab bar must render DockPopOutBack"
    );
    assert!(
        dock_backs.iter().any(|&at| contains(float_title, at)),
        "contained floating title bar must render DockFloatingBack"
    );
    assert!(
        !dock_backs.iter().any(|&at| contains(float_header, at)),
        "contained floating internal tab bar on a pop-out must not render DockPopOutBack"
    );

    // Case 2: Pop-out with a bare pane in Main and a contained floating frame with a tab bar
    // must still omit DockPopOutBack on the floating tab bar AND render the surface fallback DockBack.
    let bare_main_pop = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::pane(B)),
        )
        .with_viewport_placement(placement(20.0, 560.0))
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<21>(), DockNode::tabs([C, D])),
            rect(60.0, 120.0, 320.0, 200.0),
        )),
    ])
    .unwrap();
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(bare_main_pop), cx).unwrap());
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    probe.take();
    frame(&mut pop);
    let dock_backs: Vec<Point<Pixels>> = probe
        .take()
        .into_iter()
        .filter_map(|event| match event {
            ChromePaint::Control(DockIcon::DockBack, at) => Some(at),
            _ => None,
        })
        .collect();
    let pop_layout = work.read(|ws| ws.last_layout(POP_OUT).unwrap().clone());
    let float_tabs = work.tabs(C);
    let float_header = pop_layout.tabs(float_tabs).unwrap().header_bounds.unwrap();
    let float_title = pop_layout
        .floating(FLOAT)
        .unwrap()
        .visible_title_bounds()
        .unwrap();
    assert!(
        !dock_backs.iter().any(|&at| contains(float_header, at)),
        "contained floating tab bar must never render DockPopOutBack even when main is headerless"
    );
    let surface_dock_back = dock_backs
        .into_iter()
        .find(|&at| !contains(float_title, at) && contains(pop_layout.main_bounds, at))
        .expect("headerless pop-out must still render surface-level fallback DockPopOutBack");
    // While the contained float exists, DockPopOutBack is disabled by core policy.
    pop.simulate_click(surface_dock_back, Modifiers::none());
    work.frame();
    assert_eq!(work.read(|ws| ws.dockspace().surfaces().len()), 2);

    // Once the contained float is closed, surface-level DockPopOutBack becomes enabled and
    // clicking it returns the headerless pop-out back to primary.
    work.update(|ws, window, cx| {
        let root = ws.dockspace().item_location(C).unwrap().root;
        ws.request_close(CloseScope::Root(root), window, cx)
            .unwrap();
    });
    probe.take();
    frame(&mut pop);
    let surface_dock_back = probe.control(DockIcon::DockBack);
    pop.simulate_click(surface_dock_back, Modifiers::none());
    work.frame();
    assert_eq!(
        work.read(|ws| ws.dockspace().surfaces().len()),
        1,
        "clicking enabled surface-level DockPopOutBack returns pop-out to primary"
    );
}

#[gpui::test]
fn zero_tab_bar_height_zoom_renders_clickable_fallback_unzoom_inside_main_bounds(
    cx: &mut TestAppContext,
) {
    use dockspace::EdgeInsets;

    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
        work.panel(A, "Alpha");
        work.panel(B, "Beta");
        let probe = ChromeProbe::default();
        let node = work.tabs(A);
        work.update(|ws, _, cx| {
            ws.set_skin(probe.clone(), cx);
            ws.set_direction(direction, cx);
            ws.customize_style(
                |style| {
                    style.metrics.tab_bar_height = 0.0;
                },
                cx,
            );
            ws.edit(cx, |core| {
                core.config_mut().surface_padding = EdgeInsets::uniform(18.0);
                core.zoom(MAIN_SURFACE, ZoomTarget::Node(node))
            })
            .unwrap();
        });
        probe.take();
        work.frame();

        let layout = work.layout();
        assert!(
            layout.needs_surface_unzoom_fallback(),
            "zero tab_bar_height while zoomed requires surface-level unzoom fallback"
        );
        assert!(
            layout.tabs(node).unwrap().header_bounds.is_none(),
            "zero tab_bar_height omits tab bar header"
        );

        let unzoom_at = probe.control(DockIcon::Minimize);
        let x = f64::from(unzoom_at.x);
        let y = f64::from(unzoom_at.y);
        assert!(
            x >= layout.main_bounds.x()
                && x <= layout.main_bounds.max().x()
                && y >= layout.main_bounds.y()
                && y <= layout.main_bounds.max().y(),
            "fallback unzoom control ({x}, {y}) must sit inside main_bounds {:?} in {direction:?}",
            layout.main_bounds
        );

        // Verify the opaque pill backdrop is painted behind the fallback control inside main_bounds.
        let pill_bg = work.read(|ws| ws.theme().drawers.mode_pill_bg);
        let has_pill = work.ui.update(|window, _| {
            let scale = window.scale_factor();
            window.painted_quads().into_iter().any(|quad| {
                if quad.background != pill_bg.into() {
                    return false;
                }
                let qx = f64::from(quad.bounds.origin.x.as_f32() / scale);
                let qy = f64::from(quad.bounds.origin.y.as_f32() / scale);
                let qw = f64::from(quad.bounds.size.width.as_f32() / scale);
                let qh = f64::from(quad.bounds.size.height.as_f32() / scale);
                x >= qx && x <= qx + qw && y >= qy && y <= qy + qh
            })
        });
        assert!(
            has_pill,
            "fallback unzoom control must be wrapped in an opaque pill backdrop"
        );

        // Clicking the fallback control unzooms the surface cleanly.
        work.click(unzoom_at);
        assert_eq!(
            work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
            None,
            "clicking fallback unzoom control with tab_bar_height == 0.0 must unzoom"
        );
    }
}

#[gpui::test]
fn live_tear_off_hide_releases_preview_mount_and_reshow_reacquires_exclusively(
    cx: &mut TestAppContext,
) {
    use dockspace::{EdgeInsets, LogicalSize, ScaleFactor, ViewportSnapshot};

    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([A, B]), DockNode::tabs([C])],
        )
        .unwrap(),
    );
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, state_a) = work.panel(A, "Live Editor");
    work.panel(B, "Sibling");
    work.panel(C, "Target");

    let hints = Rc::new(RefCell::new(Vec::new()));
    let client = PhysicalRect::new(0.0, 0.0, 1000.0, 740.0).unwrap();
    let viewport = ViewportSnapshot::with_chrome_insets(
        MAIN_SURFACE,
        client,
        client,
        LogicalSize::new(1000.0, 740.0).unwrap(),
        EdgeInsets::ZERO,
        ScaleFactor::new(1.0).unwrap(),
        ScaleFactor::new(1.0).unwrap(),
        true,
    )
    .unwrap();
    let samples = Rc::new(RefCell::new(outside_sample()));
    work.update(|ws, _, cx| {
        let samples = samples.clone();
        ws.set_desktop_drag_sampler(move |_, _| Some(samples.borrow().clone()));
        ws.set_skin(HintSkin(hints.clone()), cx);
    });
    work.frame();

    let primary = work.window.window_id();
    let c_center = center(
        work.layout()
            .main
            .unwrap()
            .panes
            .iter()
            .find(|pane| pane.item == C)
            .unwrap()
            .layout_bounds,
    );
    let inside_sample = DesktopDragInput {
        cursor: PhysicalPoint::new(f64::from(c_center.x), f64::from(c_center.y)).unwrap(),
        hovered_surface: Some(MAIN_SURFACE),
        hovered_local_pos: Some(
            LogicalPoint::new(f64::from(c_center.x), f64::from(c_center.y)).unwrap(),
        ),
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![],
        viewports: vec![viewport],
    };

    // Phase 1: Tear off A outside the workspace -> ghost mounts live panel A exclusively.
    let start = work.tab(A).center();
    work.press(start);
    work.drag_to(point(px(600.0), px(300.0)), Modifiers::none());
    let surface = work
        .read(DockWorkspace::provisional_surface)
        .expect("provisional surface created on tear-off");
    let ghost_handle = get_handle(&mut work, surface);
    let mut ghost = VisualTestContext::from_window(ghost_handle, cx);
    state_a.paints.borrow_mut().clear();
    hints.borrow_mut().clear();
    work.frame();
    frame(&mut ghost);
    work.frame();
    assert!(
        hints.borrow().contains(&primary),
        "source pane shows DraggingOut placeholder while preview is visible outside"
    );
    assert!(
        !state_a.paints.borrow().contains(&primary),
        "source must not mount live panel A while ghost owns it"
    );
    assert!(
        state_a.paints.borrow().contains(&ghost_handle.window_id()),
        "ghost window mounts live panel A exclusively"
    );

    // Phase 2: Drag back inside workspace -> SetSurfaceVisible(false) triggers ghost redraw,
    // unmounts live panel from ghost, releases PreviewMount, and restores live panel in source.
    *samples.borrow_mut() = inside_sample;
    work.drag_to(c_center, Modifiers::none());
    state_a.paints.borrow_mut().clear();
    hints.borrow_mut().clear();
    work.frame();
    frame(&mut ghost);
    assert_eq!(
        work.read(DockWorkspace::provisional_surface),
        Some(surface),
        "provisional surface remains alive while hidden during active drag"
    );
    assert!(
        !hints.borrow().contains(&primary),
        "source pane must not stay stuck on DraggingOut once preview is hidden"
    );
    assert!(
        state_a.paints.borrow().contains(&primary),
        "source pane remounts live panel A after ghost releases PreviewMount"
    );
    assert!(
        !state_a.paints.borrow().contains(&ghost_handle.window_id()),
        "hidden ghost must not mount live panel A"
    );

    // Phase 3: Drag back outside workspace -> SetSurfaceVisible(true) cleanly re-acquires
    // PreviewMount so source unmounts before ghost remounts live panel A.
    *samples.borrow_mut() = outside_sample();
    work.drag_to(point(px(600.0), px(300.0)), Modifiers::none());
    state_a.paints.borrow_mut().clear();
    hints.borrow_mut().clear();
    work.frame();
    frame(&mut ghost);
    work.frame();
    assert!(
        hints.borrow().contains(&primary),
        "source pane shows DraggingOut again after re-acquiring preview"
    );
    assert!(
        !state_a.paints.borrow().contains(&primary),
        "source unmounts live panel A before ghost remounts it"
    );
    assert!(
        state_a.paints.borrow().contains(&ghost_handle.window_id()),
        "ghost remounts live panel A after SetSurfaceVisible(true)"
    );

    // Cancel drag cleanly.
    work.ui.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(work.read(DockWorkspace::provisional_surface).is_none());
    state_a.paints.borrow_mut().clear();
    work.frame();
    assert!(state_a.paints.borrow().contains(&primary));
}

#[gpui::test]
fn focus_next_region_after_same_frame_raise_defers_focus_for_occluded_float(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A]))
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([B, C])),
            rect(200.0, 40.0, 260.0, 220.0),
        ))
        .with_floating(FloatingSpec::new(
            OTHER_FLOAT,
            DockRoot::new(RootId::const_new::<4>(), DockNode::pane(D)),
            rect(200.0, 100.0, 260.0, 180.0),
        ))])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (panel_a, _) = work.panel(A, "Main");
    let (panel_b, _) = work.panel(B, "Float One Primary");
    work.panel(C, "Float One Secondary");
    work.panel(D, "Float Two");
    work.ui.update(|window, cx| {
        window.activate_window();
        panel_a.read(cx).focus.clone().focus(window, cx);
    });
    work.frame();
    assert!(!work.layout().is_pane_content_visible(B));

    // Raise FLOAT in live core before repaint so focusable_regions_into reports
    // raise_floating == None for FLOAT while stale layout still has B's content occluded.
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.bring_floating_to_front(MAIN_SURFACE, FLOAT))
            .unwrap();
        // Live region order is [Main, OTHER_FLOAT, FLOAT (frontmost, raise_floating == None)].
        // Stepping backward from Main targets FLOAT directly with raise_floating == None.
        assert!(ws.focus_prev_region(MAIN_SURFACE, cx));
    });
    work.frame();
    assert_eq!(work.layout().contained.last().map(|f| f.id), Some(FLOAT));
    assert!(
        work.ui
            .update(|window, cx| panel_b.read(cx).focus.is_focused(window)),
        "focus_prev_region must defer focus via pending_focus even when raise_floating is None"
    );
}

#[gpui::test]
fn surface_unzoom_fallback_policy_and_custom_handler(cx: &mut TestAppContext) {
    use gpui_dockspace::SurfaceUnzoomFallbackPolicy;
    use std::cell::RefCell;
    use std::rc::Rc;

    let layout = DockLayout::single(DockNode::central_tabs([A, B]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(A, "Reader");
    work.panel(B, "Notes");
    let probe = ChromeProbe::default();
    let node = work.tabs(A);
    let intercepted = Rc::new(RefCell::new(Vec::<SurfaceId>::new()));
    let intercepted_cb = Rc::clone(&intercepted);
    let ws_handle = work.ws.clone();
    work.update(|ws, _, cx| {
        ws.set_skin(probe.clone(), cx);
        ws.customize_style(
            |style| {
                style.metrics.tab_bar_height = 0.0;
            },
            cx,
        );
        ws.on_surface_unzoom(move |surface, _, cx| {
            // Re-entrant read of DockWorkspace must succeed cleanly.
            assert!(ws_handle.read(cx).dockspace().can_unzoom(surface));
            intercepted_cb.borrow_mut().push(surface);
        });
        ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Node(node)))
            .unwrap();
    });
    probe.take();
    work.frame();

    let layout = work.layout();
    assert!(layout.needs_surface_unzoom_fallback());
    let fallback_bounds = layout
        .surface_unzoom_fallback_bounds()
        .expect("Builtin policy must publish fallback bounds on SurfaceLayout");
    let origin = work
        .read(|ws| ws.surface_origin(MAIN_SURFACE))
        .expect("surface_origin must be populated for mounted surface");
    let win_fallback = work
        .read(|ws| ws.surface_unzoom_fallback_bounds(MAIN_SURFACE))
        .expect("window-space surface_unzoom_fallback_bounds must be populated");
    let unzoom_at = probe.control(DockIcon::Minimize);
    assert!(win_fallback.contains(&unzoom_at));
    assert!(
        fallback_bounds.contains(
            dockspace::LogicalPoint::new(
                f64::from(unzoom_at.x - origin.x),
                f64::from(unzoom_at.y - origin.y)
            )
            .unwrap()
        ),
        "published fallback bounds {fallback_bounds:?} must contain painted control center {unzoom_at:?}"
    );

    // Clicking with a custom on_surface_unzoom handler invokes the handler without forcing unzoom.
    work.click(unzoom_at);
    work.frame();
    assert_eq!(*intercepted.borrow(), vec![MAIN_SURFACE]);
    assert_eq!(
        work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
        Some(ZoomTarget::Node(node))
    );

    // HostManaged suppresses the built-in fallback control and clears published bounds.
    work.update(|ws, _, cx| {
        ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::HostManaged, cx);
    });
    probe.take();
    work.frame();
    let layout = work.layout();
    assert!(layout.needs_surface_unzoom_fallback());
    assert!(layout.surface_unzoom_fallback_bounds().is_none());
    assert_eq!(
        work.read(DockWorkspace::surface_unzoom_fallback_policy),
        SurfaceUnzoomFallbackPolicy::HostManaged
    );

    // Clearing the handler and restoring Builtin restores default unzoom on click.
    work.update(|ws, _, cx| {
        ws.clear_surface_unzoom_handler();
        ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::Builtin, cx);
    });
    probe.take();
    work.frame();
    let unzoom_at = probe.control(DockIcon::Minimize);
    work.click(unzoom_at);
    work.frame();
    assert_eq!(work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)), None);
}
