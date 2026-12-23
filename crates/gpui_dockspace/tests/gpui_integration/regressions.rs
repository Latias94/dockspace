use super::*;
use dockspace::{
    DragHoverState, DropZone, EdgeDockMode, EdgeDockPolicy, EdgeInsets, GuideClusterScope,
    LogicalSize, ScaleFactor, SurfaceHitOwner, ViewportSnapshot,
};

fn split() -> DockNode {
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::central_tabs([A, B]), DockNode::tabs([C, D])],
    )
    .unwrap()
}

fn drawer(node: DockNode) -> EdgeDockSpec {
    EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<8>(), node),
        300.0,
    )
}

fn with_drawer(dock: EdgeDockSpec) -> DockLayout {
    DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_edge_dock(dock)]).unwrap()
}

#[gpui::test]
fn shrink_projects_floats_without_committing_even_while_zoomed(cx: &mut TestAppContext) {
    let original = rect(760.0, 520.0, 220.0, 200.0);
    let reference = rect(0.0, 0.0, 1000.0, 740.0);
    let float = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<5>(), DockNode::pane(B)),
        original,
    )
    .with_work_rect(reference);
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(float)]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let updates = Rc::new(Cell::new(0));
    let _subscription = work.ui.update(|_, cx| {
        let updates = updates.clone();
        cx.subscribe(&work.ws, move |_, event, _| {
            if matches!(event, DockEvent::FloatingUpdated { .. }) {
                updates.set(updates.get() + 1);
            }
        })
    });
    let title = work.layout().contained[0].title_bounds;
    for zoomed in [false, true] {
        if zoomed {
            work.update(|ws, _, cx| {
                ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(A)))
                    .unwrap();
            });
            work.frame();
        }
        let version = work.read(|ws| ws.dockspace().version());
        for (width, height) in [(420.0, 280.0), (1000.0, 740.0)] {
            work.ui.simulate_resize(size(px(width), px(height)));
            work.frame();
            let frame = work.layout();
            if width < 500.0 {
                assert!(title.intersect(frame.padded_bounds).is_none());
            }
            if zoomed {
                assert_eq!(frame.contained, []);
            } else {
                let projected = &frame.contained[0];
                assert!(
                    projected
                        .title_bounds
                        .intersect(frame.padded_bounds)
                        .is_some()
                );
                assert_eq!(
                    projected.clip_bounds,
                    projected
                        .outer_bounds
                        .intersect(frame.padded_bounds)
                        .unwrap()
                );
            }
            work.read(|ws| {
                let core = ws.dockspace();
                assert_eq!(core.floating_bounds(MAIN_SURFACE, FLOAT), Some(original));
                assert_eq!(
                    core.to_layout().surfaces[0].floating[0].work_rect,
                    Some(reference)
                );
                assert_eq!(core.version(), version);
            });
            assert_eq!(updates.get(), 0);
        }
        if zoomed {
            work.update(|ws, _, cx| ws.edit(cx, |core| core.unzoom(MAIN_SURFACE)).unwrap());
            work.frame();
        }
        assert_eq!(work.layout().contained[0].outer_bounds, original);
    }
}

#[gpui::test]
fn inset_desktop_samples_resolve_mounted_tab_gaps_and_chrome(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, DockLayout::single(split()), DockPolicy::default());
    let origin = point(px(48.0), px(64.0));
    work.window
        .update(cx, |root, _, cx| {
            root.mount_origin = origin;
            cx.notify();
        })
        .unwrap();
    let desktop = Rc::new(RefCell::new(None));
    work.update(|ws, _, _| {
        let desktop = desktop.clone();
        ws.set_desktop_drag_sampler(move |_, _| desktop.borrow().clone());
    });
    work.frame();
    assert_eq!(work.layout().bounds, rect(0.0, 0.0, 952.0, 676.0));
    let client = PhysicalRect::new(-1800.0, 100.0, 1500.0, 1110.0).unwrap();
    let viewport = ViewportSnapshot::with_chrome_insets(
        MAIN_SURFACE,
        client,
        client,
        LogicalSize::new(1000.0, 740.0).unwrap(),
        EdgeInsets::new(48.0, 64.0, 0.0, 0.0),
        ScaleFactor::new(1.5).unwrap(),
        ScaleFactor::new(2.0).unwrap(),
        true,
    )
    .unwrap();
    let sample = |at: Point<Pixels>| {
        let cursor = viewport
            .local_to_desktop(LogicalPoint::new(f64::from(at.x), f64::from(at.y)).unwrap())
            .unwrap();
        *desktop.borrow_mut() = Some(DesktopDragInput {
            cursor,
            hovered_surface: Some(MAIN_SURFACE),
            hovered_local_pos: Some(viewport.desktop_to_local(cursor).unwrap()),
            viewports: vec![viewport],
            ..outside_sample()
        });
    };
    let start = work.tab(A).center();
    let dest = work.tab(D);
    work.press(start);
    for (delta, index) in [(-2.0, 1), (2.0, 2)] {
        let at = dest.center() + point(px(delta), px(0.0));
        sample(at);
        work.drag_to(at, Modifiers::none());
        let gap = work.layout().overlay.unwrap().tab_gap.unwrap();
        assert_eq!((gap.tabs_node, gap.index), (work.tabs(D), index));
        assert_eq!(gap.header_bounds.y(), 0.0);
    }
    let chrome = point(dest.center().x, origin.y - px(0.5));
    sample(chrome);
    work.drag_to(chrome, Modifiers::none());
    assert_eq!(
        work.read(|ws| ws.dockspace().active_drag_hover_state()),
        Some(DragHoverState::OwnChrome)
    );
    assert!(work.layout().overlay.is_none());
    work.release(chrome, Modifiers::none());
    assert_ne!(work.tabs(A), work.tabs(D));
}

#[gpui::test]
fn child_focus_cannot_route_shortcuts_through_an_island(cx: &mut TestAppContext) {
    for bare in [false, true] {
        let mut app = cx.new_app();
        let left = if bare {
            DockNode::pane(A)
        } else {
            DockNode::tabs([A, B])
        };
        let main = DockNode::split(
            Axis::Horizontal,
            [(left, 1.0), (DockNode::central_tabs([C, D]), 3.0)],
        )
        .unwrap();
        let dock = drawer(DockNode::pane(E))
            .with_mode(EdgeDockMode::Island)
            .with_open(false);
        let layout = DockLayout::new([main_surface(main).with_edge_dock(dock)]).unwrap();
        let mut work = Fixture::new(&mut app, layout, DockPolicy::default());
        let (panel, _) = work.panel(A, "Editor");
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| core.config_mut().island_inset = EdgeInsets::ZERO);
        });
        work.frame();
        work.ui
            .update(|window, cx| panel.read(cx).child_focus.clone().focus(window, cx));
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| {
                core.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, true)
            })
            .unwrap()
        });
        work.frame();
        let node = work.tabs(A);
        let frame = work.layout();
        let bounds = frame.main.as_ref().unwrap().node_bounds[&node];
        assert!(frame.is_rect_fully_occluded_by_upper_layers(bounds, SurfaceHitOwner::Main));
        let before = work.read(|ws| ws.dockspace().to_layout());
        for key in ["ctrl-tab", CLOSE_SHORTCUT] {
            assert_eq!(
                work.update(|ws, window, cx| ws.focused_item(window, cx)),
                Some(A)
            );
            work.ui.simulate_keystrokes(key);
            work.frame();
            assert_eq!(work.read(|ws| ws.dockspace().to_layout()), before);
        }
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| {
                core.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 160.0)
            })
            .unwrap();
        });
        work.frame();
        let frame = work.layout();
        assert!(frame.edge_docks[0].bounds.intersect(bounds).is_some());
        assert!(!frame.is_rect_fully_occluded_by_upper_layers(bounds, SurfaceHitOwner::Main));
        if !bare {
            work.ui.simulate_keystrokes("ctrl-tab");
            work.frame();
            assert!(work.active(B));
        }
        work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
        assert!(!work.read(|ws| ws.dockspace().is_item_open(if bare { A } else { B })));
        assert!(work.active(C));
    }
}

fn header_fixture(cx: &mut TestAppContext, bare: bool) -> (Fixture, Point<Pixels>) {
    let node = if bare {
        DockNode::pane(C)
    } else {
        DockNode::tabs([C, D])
    };
    let mut work = Fixture::new(cx, with_drawer(drawer(node)), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let at = probe.control(DockIcon::Float);
    (work, at)
}

#[gpui::test]
fn internal_drag_over_header_controls_cancels_docking_and_dwell(cx: &mut TestAppContext) {
    for bare in [false, true] {
        let mut app = cx.new_app();
        let (mut work, at) = header_fixture(&mut app, bare);
        let start = work.tab(A).center();
        let inactive = work.tab(B).center();
        let before = work.read(|ws| ws.dockspace().to_layout());
        work.press(start);
        work.drag_to(inactive, Modifiers::none());
        assert!(work.read(|ws| ws.dockspace().next_timer_deadline().is_some()));
        work.drag_to(at, Modifiers::none());
        assert_eq!(
            work.read(|ws| ws.dockspace().active_drag_hover_state()),
            Some(DragHoverState::OwnChrome)
        );
        assert!(work.read(|ws| ws.dockspace().next_timer_deadline().is_none()));
        assert!(work.layout().overlay.is_none());
        work.release(at, Modifiers::none());
        assert_eq!(work.read(|ws| ws.dockspace().to_layout()), before);
    }
}

#[gpui::test]
fn external_drag_over_header_controls_clears_target_and_dwell(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut app = cx.new_app();
        let mut work = Fixture::new(&mut app, tabs_layout(), DockPolicy::default());
        let probe = ChromeProbe::default();
        work.update(|ws, _, cx| {
            ws.set_skin(probe.clone(), cx);
            ws.set_direction(direction, cx);
        });
        work.frame();
        for icon in [
            DockIcon::Ellipsis,
            DockIcon::ChevronsUpDown,
            DockIcon::Maximize,
        ] {
            let at = probe.control(icon);
            let inactive = work.tab(B).center();
            work.update(|ws, window, cx| {
                let armed = ws
                    .update_external_drag(MAIN_SURFACE, inactive, window, cx)
                    .unwrap();
                assert!(armed.target.is_some() && armed.next_timer.is_some());
                let blocked = ws
                    .update_external_drag(MAIN_SURFACE, at, window, cx)
                    .unwrap();
                assert!(blocked.target.is_none() && blocked.overlay.tab_gap.is_none());
                assert!(
                    blocked.next_timer.is_none() && ws.dockspace().next_timer_deadline().is_none()
                );
                assert!(
                    ws.finish_external_drag(MAIN_SURFACE, at, window, cx)
                        .is_none()
                );
            });
            work.frame();
        }
    }
}

#[gpui::test]
fn drawer_mode_controls_respect_local_and_global_policy(cx: &mut TestAppContext) {
    for (allow_mode_change, locked) in [(false, false), (true, true)] {
        for node in [DockNode::tabs([C]), DockNode::pane(C)] {
            let mut app = cx.new_app();
            let mut layout = with_drawer(drawer(node));
            let policy = EdgeDockPolicy {
                allow_mode_change,
                ..EdgeDockPolicy::default_for(DockSide::Left)
            };
            assert!(
                layout
                    .apply_edge_dock_policy(MAIN_SURFACE, DockSide::Left, policy)
                    .unwrap()
            );
            let mut work = Fixture::new(
                &mut app,
                layout,
                DockPolicy {
                    locked,
                    ..DockPolicy::default()
                },
            );
            let probe = ChromeProbe::default();
            work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
            work.frame();
            assert!(!work.read(|ws| {
                ws.dockspace()
                    .can_change_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
            }));
            assert!(!work.layout().edge_docks[0].allow_mode_change);
            let paints = probe.take();
            assert!(
                paints
                    .iter()
                    .any(|event| matches!(event, ChromePaint::Control(DockIcon::Ellipsis, _)))
            );
            assert!(
                !paints
                    .iter()
                    .any(|event| matches!(event, ChromePaint::Control(DockIcon::Float, _)))
            );
        }
    }
}

#[gpui::test]
fn auto_collapsed_strip_can_switch_to_island(cx: &mut TestAppContext) {
    let dock = drawer(DockNode::tabs([C]))
        .with_limits(280.0, None)
        .with_collapsed_strip(32.0)
        .with_auto_collapse_below_main_min(true);
    let mut work = Fixture::new(cx, with_drawer(dock), DockPolicy::default());
    assert!(work.layout().edge_docks[0].open);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.ui.simulate_resize(size(px(260.0), px(360.0)));
    work.frame();
    let dock = &work.layout().edge_docks[0];
    assert!(dock.auto_collapsed && !dock.open && dock.allow_mode_change);
    let strip = dock.collapsed_strip_bounds.unwrap();
    let at = probe.control(DockIcon::Float);
    assert!(strip.contains(LogicalPoint::new(f64::from(at.x), f64::from(at.y)).unwrap()));
    work.click(at);
    let frame = work.layout();
    let dock = &frame.edge_docks[0];
    assert!(dock.is_island() && dock.open && !dock.auto_collapsed);
    assert_eq!(frame.main_bounds, frame.padded_bounds);
    assert!(work.active(C));
}

#[gpui::test]
fn split_only_compass_paints_and_accepts_drag_without_a_center_target(cx: &mut TestAppContext) {
    let policy = DockPolicy::default()
        .with_allow_tab_merge(false)
        .with_contained_floating(false)
        .with_multiview(false);
    let mut work = Fixture::new(cx, DockLayout::single(split()), policy);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let target = work.tabs(C);
    let start = work.tab(B).center();
    let at = center(work.layout().main.unwrap().node_bounds[&target]);
    work.press(start);
    work.drag_to(at, Modifiers::none());
    // Outer guide clearance can offset the compass from the node midpoint.
    let cluster = work
        .layout()
        .overlay
        .unwrap()
        .guide_clusters
        .into_iter()
        .find(|cluster| cluster.scope == GuideClusterScope::LocalNode(target))
        .unwrap();
    let disabled = cluster
        .buttons
        .iter()
        .find(|b| b.zone == DropZone::Center)
        .unwrap();
    assert!(!disabled.enabled);
    probe.take();
    work.drag_to(center(disabled.bounds), Modifiers::none());
    let overlay = work.layout().overlay.unwrap();
    assert!(overlay.target_owner.is_none() && overlay.drop_preview.is_none());
    assert!(
        overlay
            .guide_clusters
            .iter()
            .any(|c| c.scope == cluster.scope)
    );
    assert!(probe.take().contains(&ChromePaint::LocalGuide));
    let button = cluster
        .buttons
        .iter()
        .find(|b| b.zone == DropZone::Right && b.enabled)
        .unwrap();
    let drop = center(button.bounds);
    work.drag_to(drop, Modifiers::none());
    let overlay = work.layout().overlay.unwrap();
    assert_eq!(overlay.target_owner, Some(SurfaceHitOwner::Main));
    assert!(overlay.guide_clusters.iter().any(|c| {
        c.scope == cluster.scope
            && c.buttons
                .iter()
                .any(|b| b.zone == DropZone::Right && b.active)
    }));
    work.release(drop, Modifiers::none());
    assert_ne!(work.tabs(A), work.tabs(B));
    assert_ne!(work.tabs(B), work.tabs(C));
    assert_eq!(work.layout().main.unwrap().tabs.len(), 3);
}

#[gpui::test]
fn projected_float_alt_drag_uses_visible_grab_offset(cx: &mut TestAppContext) {
    let mut surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::tabs([A])));
    let id = FloatingId::const_new::<77>();
    surface.floating.push(FloatingSpec::new(
        id,
        DockRoot::new(RootId::const_new::<78>(), DockNode::tabs([B])),
        LogicalRect::new(650.0, 80.0, 220.0, 160.0).unwrap(),
    ));
    let mut work = Fixture::new(
        cx,
        DockLayout::new([surface]).unwrap(),
        DockPolicy::default(),
    );
    work.ui.simulate_resize(size(px(440.0), px(360.0)));
    work.frame();
    let displayed = work.layout().contained[0].outer_bounds;
    assert!(
        displayed.x() < 420.0,
        "float must be projected inside 440px surface"
    );
    let visible_title = work.layout().contained[0]
        .title_bounds
        .intersect(work.layout().contained[0].clip_bounds)
        .unwrap();
    let grab = point(
        px(visible_title.x() as f32 + 6.0),
        px(visible_title.center().y() as f32),
    );
    let alt = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    let alt_shift = Modifiers {
        alt: true,
        shift: true,
        ..Modifiers::none()
    };
    work.ui.simulate_mouse_down(grab, MouseButton::Left, alt);
    work.frame();
    assert!(work.read(|ws| ws.dockspace().is_dragging()));
    let moved = point(grab.x - px(100.0), grab.y);
    work.drag_to(moved, alt_shift);
    let preview = work
        .layout()
        .overlay
        .and_then(|o| o.floating_preview)
        .expect("floating preview");
    assert!(
        (preview.x() - (displayed.x() - 100.0)).abs() < 2.0,
        "Alt-drag preview ({}) should track displayed x ({}) minus 100, not stale committed x=650",
        preview.x(),
        displayed.x()
    );
    work.release(moved, alt_shift);
}

#[gpui::test]
fn narrow_manual_collapsed_strip_mode_button_beats_resize_handle(cx: &mut TestAppContext) {
    let dock = drawer(DockNode::tabs([C]))
        .with_open(false)
        .with_collapsed_strip(8.0);
    let mut work = Fixture::new(cx, with_drawer(dock), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.config_mut().edge_dock_resize_hit_extent = 16.0;
        });
        ws.set_skin(probe.clone(), cx);
    });
    work.frame();
    let dock = &work.layout().edge_docks[0];
    assert!(!dock.open && !dock.auto_collapsed && dock.resize_handle.is_some());
    let at = probe.control(DockIcon::Float);
    work.click(at);
    let after = &work.layout().edge_docks[0];
    assert!(
        after.is_island(),
        "clicking mode button on narrow 8px manual strip must toggle Island instead of starting resize"
    );
    assert!(!work.read(|ws| ws.dockspace().is_resizing()));
}

#[gpui::test]
fn programmatic_activate_item_does_not_focus_occluded_pane(cx: &mut TestAppContext) {
    let dock = drawer(DockNode::tabs([C]))
        .with_mode(EdgeDockMode::Island)
        .with_open(true);
    let mut surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([A, B])),
    );
    surface.edge_docks.push(dock);
    let mut work = Fixture::new(
        cx,
        DockLayout::new([surface]).unwrap(),
        DockPolicy::default(),
    );
    let (a, _) = work.panel(A, "A");
    let (c, _) = work.panel(C, "C");
    work.ui.simulate_resize(size(px(280.0), px(280.0)));
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.config_mut().island_inset = EdgeInsets::ZERO;
            core.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 280.0)
                .unwrap();
        });
    });
    work.frame();
    work.ui
        .update(|window, cx| c.read(cx).focus.clone().focus(window, cx));
    work.frame();
    assert!(
        work.ui
            .update(|window, cx| c.read(cx).focus.is_focused(window))
    );
    work.update(|ws, _, cx| ws.activate_item(A, cx).unwrap());
    work.frame();
    assert!(
        !work
            .ui
            .update(|window, cx| a.read(cx).focus.is_focused(window)),
        "activating a pane completely covered by an Island must not steal native focus"
    );
}

#[gpui::test]
fn background_float_docks_back_on_first_click_after_raise(cx: &mut TestAppContext) {
    let lower = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C])),
        rect(90.0, 50.0, 420.0, 310.0),
    );
    let upper = FloatingSpec::new(
        OTHER_FLOAT,
        DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([D])),
        rect(300.0, 170.0, 410.0, 260.0),
    );
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A, B]))
        .with_floating(lower)
        .with_floating(upper)])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let title = work.layout().contained[0].title_bounds;
    let back = point(px((title.max().x() - 65.0) as f32), center(title).y);
    let before = work.read(|ws| ws.dockspace().revision());
    work.press(back);
    work.frame();
    work.read(|ws| {
        let ds = ws.dockspace();
        assert_eq!(ds.contained_floatings(MAIN_SURFACE), [OTHER_FLOAT, FLOAT]);
        assert_eq!(ds.geometry_version(), before.geometry);
        assert_eq!(ds.z_order_version(), before.z_order + 1);
    });
    work.release(back, Modifiers::none());
    work.read(|ws| {
        assert_eq!(
            ws.dockspace().contained_floatings(MAIN_SURFACE),
            [OTHER_FLOAT]
        );
        assert_eq!(ws.dockspace().item_location(C).unwrap().floating, None);
    });
}

#[gpui::test]
fn derived_titles_follow_panel_and_label_changes_across_pure_raises(cx: &mut TestAppContext) {
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A]))
            .with_floating(FloatingSpec::new(
                FLOAT,
                DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([D])),
                rect(100.0, 50.0, 380.0, 300.0),
            ))
            .with_floating(FloatingSpec::new(
                OTHER_FLOAT,
                DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([E])),
                rect(220.0, 130.0, 380.0, 300.0),
            )),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B])),
        )
        .with_viewport_placement(placement(20.0, 440.0)),
    ])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (panel, _) = work.panel(B, "Diagnostics");
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));
    let geometry = work.read(|ws| ws.dockspace().geometry_version());
    panel.update(cx, |panel, cx| {
        panel.title = "Renamed".into();
        cx.notify();
    });
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Renamed"));
    work.panel(B, "Replacement");
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Replacement"));
    work.update(|ws, _, cx| {
        assert!(
            ws.edit(cx, |core| core.bring_floating_to_front(MAIN_SURFACE, FLOAT))
                .unwrap()
        );
    });
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Replacement"));
    let fallback = work.update(|ws, _, cx| {
        ws.unregister_panel(B, cx);
        ws.labels().window.clone()
    });
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some(fallback.as_ref()));
    work.update(|ws, _, cx| ws.customize_style(|style| style.labels.window = "Tools".into(), cx));
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Tools"));
    assert_eq!(work.read(|ws| ws.dockspace().geometry_version()), geometry);
}

#[gpui::test]
fn replacing_core_at_same_geometry_revision_refreshes_pop_out_title(cx: &mut TestAppContext) {
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C])),
        )
        .with_viewport_placement(placement(20.0, 440.0)),
    ])
    .unwrap();
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    work.panel(B, "Diagnostics");
    work.panel(C, "Profiler");
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.set_item_visibility(C, false))
            .unwrap()
    });
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));
    let mut replacement = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    replacement.set_item_visibility(B, false).unwrap();
    work.update(|ws, _, cx| {
        assert_eq!(
            ws.dockspace().geometry_version(),
            replacement.geometry_version()
        );
        ws.edit(cx, |core| *core = replacement);
    });
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Profiler"));
}

#[gpui::test]
fn dwell_deadline_survives_disabled_and_reduced_motion(cx: &mut TestAppContext) {
    for reduced in [false, true] {
        let mut app = cx.new_app();
        let mut work = Fixture::new(&mut app, tabs_layout(), DockPolicy::default());
        work.ui.update(|_, cx| cx.set_reduce_motion(reduced));
        #[cfg(feature = "motion")]
        if reduced {
            work.update(|ws, _, cx| {
                ws.set_motion(
                    Some((
                        dockspace::MotionSettings::default(),
                        dockspace::MotionPreference::Unknown,
                    )),
                    cx,
                );
            });
        }
        let interval = work.read(|ws| ws.dockspace().config().hover_tab_dwell);
        let from = work.tab(A).center();
        let inactive = work.tab(B).center();
        work.press(from);
        work.drag_to(inactive, Modifiers::none());
        app.executor().advance_clock(interval / 2);
        work.frame();
        let layout = work.layout();
        assert!(!layout.motion_active);
        let dwell = layout.overlay.unwrap().hovered_tab_dwell.unwrap();
        if !reduced || !cfg!(feature = "motion") {
            assert_eq!(dwell.progress, 0.0);
        }
        assert!(work.active(A));
        app.executor().advance_clock(interval);
        work.frame();
        assert!(work.active(B));
        work.release(inactive, Modifiers::none());
    }
}
