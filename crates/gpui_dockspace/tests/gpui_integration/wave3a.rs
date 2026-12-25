use super::*;
use dockspace::{EdgeDockMode, EdgeInsets};
use dockspace_chrome::{ChromeSurfaceState, SurfaceHitOptions};
use gpui_dockspace::a11y::A11yTree;

fn pop_layout(node: DockNode, floating: bool) -> DockLayout {
    let mut pop = DockSurface::new(POP_OUT, DockRoot::new(RootId::const_new::<20>(), node))
        .with_viewport_placement(placement(20., 560.));
    if floating {
        pop = pop.with_floating(float_spec());
    }
    DockLayout::new([main_surface(DockNode::central_tabs([A])), pop]).unwrap()
}

fn float_spec() -> FloatingSpec {
    FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<21>(), DockNode::pane(D)),
        rect(240., 0., 320., 180.),
    )
}

#[gpui::test]
fn pop_out_restore_budget_hit_testing_and_accessibility(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        pop_layout(DockNode::tabs([B, C]), false),
        DockPolicy::default(),
    );
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        ws.set_skin(probe.clone(), cx);
        ws.customize_style(|s| s.metrics.tab_bar_height = 0.5, cx);
        let node = ws.dockspace().item_location(B).unwrap().node;
        ws.edit(cx, |core| core.zoom(POP_OUT, ZoomTarget::Node(node)))
            .unwrap();
    });
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| ws.set_direction(direction, cx));
        for (width, slot) in [
            (1., 1.),
            (2., 2.),
            (22., 22.),
            (26., 22.),
            (44., 22.),
            (52., 26.),
        ] {
            pop.simulate_resize(size(px(width as f32), px(180.)));
            probe.take();
            frame(&mut pop);
            let layout = work.read(|ws| ws.last_layout(POP_OUT).unwrap().clone());
            assert_eq!(layout.main_bounds.width(), width);
            assert!(!layout.has_visible_non_floating_tab_header());
            let x = if direction == LayoutDirection::Ltr {
                width - slot
            } else {
                0.
            };
            let restore = rect(x, 0., slot, 24.);
            assert_eq!(layout.surface_unzoom_fallback_bounds(), Some(restore));
            assert_eq!(
                A11yTree::surface_unzoom_fallback(&layout).unwrap().bounds,
                restore
            );
            let chrome = ChromeSurfaceState::default();
            let hit = |point| {
                chrome.hit_surface_unzoom_fallback(&layout, point, SurfaceHitOptions::default())
            };
            assert!(hit(restore.center()));
            let paints = probe.take();
            assert!(
                paints
                    .iter()
                    .any(|p| matches!(p, ChromePaint::Control(DockIcon::Minimize, _)))
            );
            let back = paints.iter().find_map(|p| match p {
                ChromePaint::Control(DockIcon::DockBack, point) => Some(*point),
                _ => None,
            });
            assert_eq!(back.is_some(), width >= 44.);
            if let Some(at) = back {
                assert!(!hit(
                    LogicalPoint::new(f64::from(at.x), f64::from(at.y)).unwrap()
                ));
                assert!(!work.read(|ws| {
                    ws.surface_unzoom_fallback_bounds(POP_OUT)
                        .unwrap()
                        .contains(&at)
                }));
            }
        }
    }
}

#[gpui::test]
fn floating_title_covers_pop_out_corner_for_paint_and_click(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        pop_layout(DockNode::pane(B), true),
        DockPolicy::default(),
    );
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    pop.simulate_resize(size(px(560.), px(330.)));
    probe.take();
    frame(&mut pop);
    let paints = probe.take();
    let frame_index = paints
        .iter()
        .rposition(|p| *p == ChromePaint::Frame(FLOAT))
        .unwrap();
    let corner = paints[..frame_index]
        .iter()
        .rev()
        .find_map(|paint| match paint {
            ChromePaint::Control(DockIcon::DockBack, at) => Some(*at),
            _ => None,
        })
        .expect("main corner painted below floating frame");
    let close = paints[frame_index..]
        .iter()
        .find_map(|paint| match paint {
            ChromePaint::Control(DockIcon::Close, at) => Some(*at),
            _ => None,
        })
        .unwrap();
    assert!((corner.x - close.x).abs() < px(5.) && (corner.y - close.y).abs() < px(5.));
    pop.simulate_click(close, Modifiers::none());
    frame(&mut pop);
    assert!(!work.read(|ws| ws.dockspace().is_item_open(D)));
    assert!(work.read(|ws| ws.last_layout(POP_OUT).is_some()));
}

#[gpui::test]
fn closing_slot_rejects_bounds_and_navigation(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        pop_layout(DockNode::tabs([B, C]), false),
        DockPolicy::default(),
    );
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    frame(&mut pop);
    let node = work.tabs(B);
    work.update(|ws, _, cx| {
        assert!(ws.tab_bounds(POP_OUT, C.into()).is_some());
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
        ws.shutdown_pop_out_windows(cx);
        assert!(ws.tab_bounds(POP_OUT, C.into()).is_none());
        assert!(ws.surface_origin(POP_OUT).is_none());
        assert!(ws.last_layout(POP_OUT).is_none());
        assert!(!ws.focus_last_tab(POP_OUT, cx));
        assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
    });
}

#[gpui::test]
fn zero_surface_clears_layout_and_frame_until_resized(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    for empty in [size(px(0.), px(180.)), size(px(400.), px(0.))] {
        assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_some()));
        work.ui.simulate_resize(empty);
        work.frame();
        work.update(|ws, _, cx| {
            assert!(ws.last_layout(MAIN_SURFACE).is_none());
            assert!(ws.surface_origin(MAIN_SURFACE).is_none());
            assert!(ws.tab_bounds(MAIN_SURFACE, A.into()).is_none());
            assert!(!ws.focus_last_tab(MAIN_SURFACE, cx));
            assert!(!ws.a11y_tree_into(MAIN_SURFACE, &mut A11yTree::new()));
        });
        work.ui.simulate_resize(size(px(400.), px(180.)));
        work.frame();
    }
}

#[gpui::test]
fn close_press_does_not_follow_a_rebound_panel(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.panel(A, "Editor");
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    for unregister in [false, true] {
        work.frame();
        let at = probe.control(DockIcon::Close);
        assert!(work.tab(A).contains(&at));
        work.press(at);
        if unregister {
            work.update(|ws, _, cx| ws.unregister_panel(A, cx));
        }
        work.panel(A, "Editor");
        work.frame();
        work.release(at, Modifiers::none());
        assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
    }
    work.click(probe.control(DockIcon::Close));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(A)));
}

#[gpui::test]
fn floating_button_press_cannot_cross_documents(cx: &mut TestAppContext) {
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(float_spec())])
            .unwrap();
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    for reset in [false, true] {
        let close = probe.control(DockIcon::Close);
        assert!(close.x > px(500.));
        work.press(close);
        work.update(|ws, _, cx| {
            if reset {
                ws.reset_layout(layout.clone(), cx).unwrap();
            } else {
                ws.replace_dockspace(new_core(layout.clone()), cx).unwrap();
            }
        });
        work.frame();
        work.release(close, Modifiers::none());
        assert!(work.read(|ws| ws.dockspace().is_item_open(D)));
    }
    work.click(probe.control(DockIcon::Close));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(D)));
}

struct ListenerPanel {
    workspace: WeakEntity<DockWorkspace>,
    origin: Rc<Cell<Point<Pixels>>>,
    renders: Rc<Cell<usize>>,
}

impl ListenerPanel {
    fn check_geometry(&self, cx: &App) {
        let workspace = self.workspace.upgrade().unwrap();
        let ws = workspace.read(cx);
        let layout = ws.last_layout(MAIN_SURFACE).unwrap();
        let origin = self.origin.get();
        assert_eq!(ws.surface_origin(MAIN_SURFACE), Some(origin));
        assert_eq!(layout.bounds.width(), 1000. - f64::from(origin.x));
        if let Some(local) = layout.surface_unzoom_fallback_bounds() {
            assert_eq!(
                ws.surface_unzoom_fallback_bounds(MAIN_SURFACE)
                    .unwrap()
                    .center(),
                origin + center(local)
            );
        }
        self.renders.set(self.renders.get() + 1);
    }
}

impl DockPanel for ListenerPanel {
    fn title(&self, _: &App) -> SharedString {
        "Editor".into()
    }
    fn toolbar_buttons(&self, _: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        self.check_geometry(cx);
        Vec::new()
    }
}

impl Render for ListenerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_geometry(cx);
        div()
            .id("self-close")
            .size_full()
            .on_click(cx.listener(|this, _, window, cx| {
                this.workspace
                    .update(cx, |ws, cx| {
                        ws.defer_request_close(CloseScope::Item(A), window, cx);
                        assert!(ws.dockspace().is_item_open(A));
                    })
                    .unwrap();
            }))
    }
}

#[gpui::test]
fn panel_prepaint_reads_new_origin_and_listener_can_close_itself(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let origin = Rc::new(Cell::new(point(px(24.), px(36.))));
    let renders = Rc::new(Cell::new(0));
    work.window
        .update(cx, |root, _, cx| {
            root.mount_origin = origin.get();
            cx.notify();
        })
        .unwrap();
    let panel = cx.new(|_| ListenerPanel {
        workspace: work.ws.downgrade(),
        origin: origin.clone(),
        renders: renders.clone(),
    });
    work.update(|ws, _, cx| ws.register_panel(A, panel, cx));
    work.frame();
    assert!(renders.get() >= 2);
    renders.set(0);
    work.window
        .update(cx, |root, _, cx| {
            origin.set(point(px(52.), px(64.)));
            root.mount_origin = origin.get();
            work.ws.update(cx, |ws, cx| {
                ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(A)))
                    .unwrap();
            });
            cx.notify();
        })
        .unwrap();
    work.frame();
    assert!(renders.get() > 0);
    assert!(work.layout().surface_unzoom_fallback_bounds().is_some());
    work.click(point(px(300.), px(250.)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(A)));
}

#[gpui::test]
fn deferred_close_rechecks_identity_session_and_policy(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, state) = work.panel(A, "A");
    for case in 0..3 {
        work.update(|ws, window, cx| {
            ws.defer_request_close(CloseScope::Item(A), window, cx);
            match case {
                0 => state.pinned.set(true),
                1 => ws.reset_layout(tabs_layout(), cx).unwrap(),
                _ => {
                    ws.unregister_panel(A, cx);
                }
            }
        });
        work.frame();
        assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
        state.pinned.set(false);
    }
}

#[gpui::test]
fn restore_press_is_bound_to_the_original_zoom_target(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let calls = Rc::new(Cell::new(0));
    for custom in [false, true] {
        work.update(|ws, _, cx| {
            if custom {
                let calls = calls.clone();
                ws.on_surface_unzoom(move |_, _, _| calls.set(calls.get() + 1));
            }
            ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(A)))
                .unwrap();
        });
        work.frame();
        let restore = work.read(|ws| {
            ws.surface_unzoom_fallback_bounds(MAIN_SURFACE)
                .unwrap()
                .center()
        });
        work.press(restore);
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(B)))
                .unwrap();
        });
        work.frame();
        work.release(restore, Modifiers::none());
        assert_eq!(
            work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
            Some(ZoomTarget::Item(B))
        );
        assert_eq!(calls.get(), 0);
    }
}

#[gpui::test]
fn tiny_island_has_no_inner_controls_and_collapsed_strip_keeps_its_edges(cx: &mut TestAppContext) {
    let layout = {
        let dock = EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<8>(), DockNode::pane(B)),
            240.,
        )
        .with_mode(EdgeDockMode::Island)
        .with_collapsed_strip(28.)
        .with_open(false);
        DockLayout::new([main_surface(DockNode::pane(A)).with_edge_dock(dock)]).unwrap()
    };
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let strip = work.layout().edge_docks[0].collapsed_strip_bounds.unwrap();
    let at = point(px(strip.x() as f32 + 1.), center(strip).y);
    work.click(at);
    assert!(work.layout().edge_docks[0].open);
    let (_, panel) = work.panel(B, "Inspector");
    work.ui.simulate_resize(size(px(800.), px(26.)));
    panel.paints.take();
    probe.take();
    work.frame();
    let dock = &work.layout().edge_docks[0];
    assert!(dock.open && dock.bounds.height() <= 2., "{dock:?}");
    assert!(panel.paints.borrow().is_empty());
    assert!(
        !probe
            .take()
            .iter()
            .any(|p| matches!(p, ChromePaint::Control(DockIcon::DockBack, _)))
    );
    work.click(point(px(787.), px(13.)));
    assert!(work.layout().edge_docks[0].is_island());
}

#[derive(Clone, Default)]
struct GeometryProbe {
    shell: Rc<Cell<Option<Bounds<Pixels>>>>,
    grip: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl DockChromeSkin for GeometryProbe {
    fn render_floating_frame(&self, _: &dockspace::SolvedFloating, _: &DockStyle) -> AnyElement {
        let shell = self.shell.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| shell.set(Some(window.content_mask().bounds)),
        )
        .size_full()
        .into_any_element()
    }
    fn render_splitter(&self, _: Axis, hovered: bool, active: bool, _: &DockStyle) -> AnyElement {
        let grip = self.grip.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), _, _| {
                if hovered || active {
                    grip.set(Some(bounds));
                }
            },
        )
        .size_full()
        .into_any_element()
    }
}

#[gpui::test]
fn floating_shadow_uses_surface_clip_and_splitter_pill_uses_draw_center(cx: &mut TestAppContext) {
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(A), 1.), (DockNode::pane(B), 99.)],
    )
    .unwrap();
    let layout = DockLayout::new([main_surface(split).with_floating(float_spec())]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = GeometryProbe::default();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.config_mut().surface_padding = EdgeInsets::uniform(16.);
            core.config_mut().splitter_hit_extent = 320.;
            core.config_mut().overflow_policy = dockspace::PaneOverflowPolicy::Compress;
        });
        ws.set_skin(probe.clone(), cx);
    });
    work.frame();
    assert_eq!(
        probe.shell.get(),
        Some(Bounds::new(Point::default(), size(px(1000.), px(740.))))
    );
    let splitter = work.layout().main.unwrap().splitters[0];
    assert_ne!(splitter.draw_bounds.center(), splitter.hit_bounds.center());
    let at = center(splitter.hit_bounds);
    work.ui.simulate_mouse_move(at, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(200));
    for active in [false, true] {
        if active {
            work.press(at);
        }
        work.frame();
        let expected = work.read(|ws| {
            let m = ws.metrics();
            let length = if active {
                m.splitter_pill_active_length
            } else {
                m.splitter_pill_hover_length
            };
            splitter
                .pill_bounds(f64::from(length), f64::from(m.splitter_pill_thickness))
                .unwrap()
        });
        let grip = probe.grip.take().unwrap();
        assert_eq!(
            grip.size,
            size(px(expected.width() as f32), px(expected.height() as f32))
        );
        assert_eq!(grip.center(), center(expected));
    }
    work.release(at, Modifiers::none());
}

#[gpui::test]
fn pending_tab_list_close_is_invalidated_on_panel_relocation(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    let (old, _) = work.panel(B, "Beta");
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    work.click(probe.control(DockIcon::ChevronsUpDown));
    let close = probe.control(DockIcon::Close);
    assert!(close.y > work.tab(B).bottom());
    work.press(close);
    work.update(|ws, _, cx| ws.register_panel(C, old, cx));
    work.panel(B, "New Beta");
    work.frame();
    work.release(close, Modifiers::none());
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
    let bg = work.read(|ws| ws.theme().popups.bg);
    work.ui.update(|window, _| {
        assert!(
            !window
                .painted_quads()
                .iter()
                .any(|q| q.background == bg.into())
        );
    });
}

#[gpui::test]
fn generation_change_cancels_close_even_without_replacing_the_panel(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.panel(A, "Alpha");
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let close = probe.control(DockIcon::Close);
    work.press(close);
    work.update(|ws, _, cx| assert!(ws.edit(cx, |core| core.renew_item_instance(A))));
    work.frame();
    work.release(close, Modifiers::none());
    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
}

#[gpui::test]
fn island_mode_button_wins_over_pop_out_dock_back(cx: &mut TestAppContext) {
    let dock = EdgeDockSpec::new(
        DockSide::Right,
        DockRoot::new(RootId::const_new::<21>(), DockNode::pane(C)),
        180.,
    )
    .with_mode(EdgeDockMode::Island);
    let pop = DockSurface::new(
        POP_OUT,
        DockRoot::new(RootId::const_new::<20>(), DockNode::pane(B)),
    )
    .with_edge_dock(dock)
    .with_viewport_placement(placement(20., 560.));
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])), pop]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.config_mut().island_inset = EdgeInsets::ZERO);
        ws.set_skin(probe.clone(), cx);
    });
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    probe.take();
    frame(&mut pop);
    let buttons: Vec<_> = probe
        .take()
        .into_iter()
        .filter_map(|paint| match paint {
            ChromePaint::Control(DockIcon::DockBack, at) => Some(at),
            _ => None,
        })
        .collect();
    assert!(buttons.len() >= 2);
    let main = buttons[buttons.len() - 2];
    let island = buttons[buttons.len() - 1];
    assert!(main.x > island.x && (main.x - island.x) < px(12.));
    pop.simulate_click(island, Modifiers::none());
    frame(&mut pop);
    assert!(work.read(|ws| !ws.last_layout(POP_OUT).unwrap().edge_docks[0].is_island()));
}

#[gpui::test]
fn resize_only_clears_pending_so_user_resizes_never_snap_back(cx: &mut TestAppContext) {
    let pop_surface = DockSurface::new(
        POP_OUT,
        DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C])),
    )
    .with_viewport_placement(placement(40., 400.));
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])), pop_surface]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let pop_handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(pop_handle, cx);
    frame(&mut pop);
    let requested = placement(180., 520.);
    work.update(|ws, _, cx| {
        let mut next = ws.dockspace().to_layout();
        next.surfaces
            .iter_mut()
            .find(|s| s.id == POP_OUT)
            .unwrap()
            .viewport_placement = Some(requested);
        ws.reset_layout(next, cx).unwrap();
    });
    cx.run_until_parked();
    frame(&mut pop);
    // Unchanged-origin geometry notification keeps the saved requested origin.
    assert_eq!(
        work.read(|ws| ws.dockspace().surface_viewport_placement(POP_OUT)),
        Some(requested)
    );
    // Manual user resize followed by an unrelated tab switch must NOT snap back to 520px.
    pop.simulate_resize(gpui::size(px(660.), px(420.)));
    cx.run_until_parked();
    work.update(|ws, _, cx| {
        let tabs = ws.dockspace().item_location(C).unwrap().node;
        ws.edit(cx, |core| {
            core.select_tab(tabs, C.into()).unwrap();
        });
    });
    cx.run_until_parked();
    pop.update(|window, _| {
        assert_eq!(window.viewport_size(), gpui::size(px(660.), px(420.)));
    });
}

#[gpui::test]
fn open_context_menu_invalidates_on_item_generation_bump(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let tab_center = work.read(|ws| {
        let tabs = ws.dockspace().item_location(A).unwrap().node;
        let rect = ws.tab_bounds(MAIN_SURFACE, A.into()).unwrap();
        let _ = tabs;
        rect.center()
    });
    work.ui
        .simulate_mouse_down(tab_center, MouseButton::Right, Modifiers::none());
    work.ui
        .simulate_mouse_up(tab_center, MouseButton::Right, Modifiers::none());
    frame(&mut work.ui);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            assert!(core.renew_item_instance(A));
        });
    });
    frame(&mut work.ui);
    // Enter should not execute Close against the renewed instance because the stale menu cleared.
    work.ui.simulate_keystrokes("enter");
    frame(&mut work.ui);
    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
}
