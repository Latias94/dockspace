use super::*;
use dockspace::{DragHoverState, EdgeDockMode, EdgeInsets, SurfaceHitOwner, TabBarVisibility};

const DRAWER: RootId = RootId::const_new::<8>();

fn drawer(node: DockNode, mode: EdgeDockMode) -> EdgeDockSpec {
    EdgeDockSpec::new(DockSide::Left, DockRoot::new(DRAWER, node), 280.0)
        .with_mode(mode)
        .with_collapsible(false)
}

fn split() -> DockNode {
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::central_tabs([A, B]), DockNode::tabs([C])],
    )
    .unwrap()
}

#[gpui::test]
fn drawer_mode_is_reachable_from_tab_menu_header_and_headerless_pill(cx: &mut TestAppContext) {
    for (node, hidden) in [
        (DockNode::tabs([D]), false),
        (DockNode::tabs([D]), true),
        (DockNode::pane(D), false),
    ] {
        let mut app = cx.new_app();
        let dock = drawer(node, EdgeDockMode::Docked);
        let layout =
            DockLayout::new([main_surface(DockNode::central_tabs([A])).with_edge_dock(dock)])
                .unwrap();
        let mut policy = DockPolicy::default();
        if hidden {
            policy.tab_bar_visibility = TabBarVisibility::Hidden;
        }
        let mut work = Fixture::new(&mut app, layout, policy);
        let probe = ChromeProbe::default();
        work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
        work.frame();
        let docked = work.layout().main_bounds;
        let at = probe.control(DockIcon::Float);
        work.click(at);
        let layout = work.layout();
        assert!(layout.edge_docks[0].is_island());
        assert_eq!(layout.main_bounds, layout.padded_bounds);
        assert!(layout.main_bounds.width() > docked.width());
        let at = probe.control(DockIcon::DockBack);
        work.click(at);
        assert_eq!(work.layout().main_bounds, docked);
        assert!(!work.layout().edge_docks[0].is_island());
        if !hidden && !layout.edge_docks[0].tree.as_ref().unwrap().tabs.is_empty() {
            let at = work.tab(D).center();
            work.ui
                .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            work.frame();
            work.ui.simulate_keystrokes("down enter");
            work.frame();
            assert!(work.layout().edge_docks[0].is_island());
        }
    }
}

#[gpui::test]
fn island_consumes_main_tabs_context_clicks_scroll_drag_and_splitter_hits(cx: &mut TestAppContext) {
    let dock = EdgeDockSpec::new(
        DockSide::Top,
        DockRoot::new(DRAWER, DockNode::pane(D)),
        220.0,
    )
    .with_mode(EdgeDockMode::Island);
    let layout = DockLayout::new([main_surface(split()).with_edge_dock(dock)]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, main) = work.panel(A, "Behind");
    let (_, inactive) = work.panel(B, "Inactive");
    inactive.read_workspace_in_menu.set(true);
    let (_, island) = work.panel(D, "Overlay");
    work.update(|ws, _, cx| ws.edit(cx, |core| core.config_mut().island_inset = EdgeInsets::ZERO));
    work.frame();
    let at = work.tab(B).center();
    work.click(at);
    assert!(work.active(A));
    assert!(!work.active(B));
    work.ui
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    work.ui
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    work.frame();
    assert_eq!(inactive.menu_reads.get(), 0);
    work.press(at);
    work.drag_to(point(px(300.0), px(340.0)), Modifiers::none());
    assert!(!work.read(DockWorkspace::has_active_gesture));
    work.release(at, Modifiers::none());
    let body = point(px(100.0), px(110.0));
    work.ui.simulate_mouse_move(body, None, Modifiers::none());
    work.ui.simulate_event(ScrollEvent {
        position: body,
        delta: ScrollDelta::Lines(point(0.0, -1.0)),
        ..ScrollEvent::default()
    });
    assert_eq!((main.scrolls.get(), island.scrolls.get()), (0, 1));
    let splitter = work.layout().main.unwrap().splitters[0];
    let covered = point(center(splitter.hit_bounds).x, px(120.0));
    work.press(covered);
    assert_eq!(work.read(|ws| ws.dockspace().active_resize_target()), None);
    work.release(covered, Modifiers::none());
    let exposed = center(splitter.hit_bounds);
    work.press(exposed);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    work.release(exposed, Modifiers::none());
}

#[gpui::test]
fn island_drop_guides_and_tab_slots_belong_to_the_layer_below_floats(cx: &mut TestAppContext) {
    let dock = drawer(DockNode::tabs([D, E]), EdgeDockMode::Island);
    let frame = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([F])),
        rect(50.0, 430.0, 300.0, 210.0),
    );
    let layout = DockLayout::new([main_surface(split())
        .with_edge_dock(dock)
        .with_floating(frame)])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let start = work.tab(C).center();
    work.press(start);
    let at = center(work.layout().edge_docks[0].bounds);
    probe.take();
    work.drag_to(at, Modifiers::none());
    let owner = SurfaceHitOwner::IslandEdge(DRAWER);
    let overlay = work.layout().overlay.unwrap();
    assert_eq!(overlay.target_owner, Some(owner));
    assert!(overlay.drop_preview.is_some());
    let paints = probe.take();
    let position = |event| paints.iter().rposition(|paint| *paint == event).unwrap();
    assert!(position(ChromePaint::Preview) < position(ChromePaint::Frame(FLOAT)));
    assert!(position(ChromePaint::LocalGuide) < position(ChromePaint::Frame(FLOAT)));
    let at = work.tab(D).center();
    work.drag_to(at, Modifiers::none());
    let overlay = work.layout().overlay.unwrap();
    assert_eq!(overlay.target_owner, Some(owner));
    assert_eq!(overlay.tab_gap.unwrap().tabs_node, work.tabs(D));
    let at = point(px(170.0), px(550.0));
    work.drag_to(at, Modifiers::none());
    assert_eq!(
        work.layout().overlay.unwrap().target_owner,
        Some(SurfaceHitOwner::Floating(FLOAT))
    );
    work.ui.simulate_keystrokes("escape");
}

#[gpui::test]
fn drag_feedback_distinguishes_own_chrome_policy_foreign_and_outside(cx: &mut TestAppContext) {
    let policy = DockPolicy::default()
        .with_contained_floating(false)
        .with_multiview(false);
    let mut work = Fixture::new(cx, DockLayout::single(split()), policy);
    let desktop = Rc::new(RefCell::new(None));
    work.update(|ws, _, _| {
        let desktop = desktop.clone();
        ws.set_desktop_drag_sampler(move |_, _| desktop.borrow().clone());
    });
    work.frame();
    let from = work.tab(A).center();
    work.press(from);
    let at = point(px(700.0), px(320.0));
    let state =
        |work: &mut Fixture| work.read(|ws| ws.dockspace().active_drag_hover_state().unwrap());
    work.drag_to(at, Modifiers::none());
    assert_eq!(state(&mut work), DragHoverState::Target);
    work.drag_to(
        at,
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
    );
    assert_eq!(state(&mut work), DragHoverState::PolicyRejected);
    assert!(!work.layout().overlay.unwrap().drop_allowed);
    assert!(work.ui.debug_bounds("dock-drop-rejected").is_some());
    for (chrome, foreign, expected) in [
        (true, false, DragHoverState::OwnChrome),
        (false, true, DragHoverState::ForeignWindow),
        (false, false, DragHoverState::OutsideWorkspace),
    ] {
        *desktop.borrow_mut() = Some(DesktopDragInput {
            over_own_chrome: chrome,
            over_foreign_window: foreign,
            ..outside_sample()
        });
        work.drag_to(at, Modifiers::none());
        assert_eq!(state(&mut work), expected);
        assert!(work.ui.debug_bounds("dock-drop-rejected").is_none());
        assert!(work.layout().overlay.is_none());
        assert!(work.read(|ws| ws.dockspace().next_timer_deadline().is_none()));
    }
    work.release(at, Modifiers::none());
    assert_ne!(work.tabs(A), work.tabs(C));
}

#[derive(Clone, Default)]
struct DividerProbe(Rc<RefCell<Vec<Bounds<Pixels>>>>);

impl DockChromeSkin for DividerProbe {
    fn render_splitter(&self, _: Axis, _: bool, _: bool, _: &DockStyle) -> AnyElement {
        let paints = self.0.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), _, _| paints.borrow_mut().push(bounds),
        )
        .size_full()
        .into_any_element()
    }
}

#[gpui::test]
fn wide_gutter_preserves_the_hit_area_and_paints_only_the_centered_line(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, DockLayout::single(split()), DockPolicy::default());
    let probe = DividerProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    for thickness in [2.0, 0.0] {
        probe.0.take();
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| {
                core.config_mut().pane_gap = 24.0;
                core.config_mut().splitter_thickness = thickness;
            });
        });
        work.frame();
        let tree = work.layout().main.unwrap();
        let splitter = tree.splitters[0];
        assert_eq!(
            tree.tabs[1].bounds.x() - tree.tabs[0].bounds.max().x(),
            24.0
        );
        assert!(splitter.hit_bounds.width() > thickness);
        let paints = probe.0.take();
        if thickness == 0.0 {
            assert_eq!(paints, []);
        } else {
            let line = paints.last().unwrap();
            assert_eq!(line.size.width, px(thickness as f32));
            assert_eq!(line.center(), center(splitter.draw_bounds));
        }
        let from = center(splitter.hit_bounds);
        work.press(from);
        assert_eq!(
            work.read(|ws| ws.dockspace().active_resize_target()),
            Some(ActiveResizeTarget::Splitter(splitter.id))
        );
        work.release(from, Modifiers::none());
    }
}

#[gpui::test]
fn compact_close_control_stays_centered_in_the_solved_slot(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let config = TabStripConfig {
        tab_horizontal_padding: 8.0,
        ..TabStripConfig::default()
    };
    let probe = ChromeProbe(Rc::default(), config);
    work.update(|ws, _, cx| ws.customize_style(|style| style.metrics.tab_strip = probe.1, cx));
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| ws.set_direction(direction, cx));
        work.frame();
        let tab = work.tab(A);
        let close = probe.control(DockIcon::Close);
        let distance = if direction == LayoutDirection::Ltr {
            tab.origin.x + tab.size.width - close.x
        } else {
            close.x - tab.origin.x
        };
        let expected = dockspace_chrome::effective_close_inset(config.tab_horizontal_padding)
            + config.close_button_extent * 0.5;
        assert!((f64::from(distance) - expected).abs() <= 0.5);
    }
}

#[gpui::test]
fn padded_recovery_leaves_core_rebased_floating_geometry_intact(cx: &mut TestAppContext) {
    let frame = FloatingSpec::new(
        FLOAT,
        DockRoot::new(DRAWER, DockNode::pane(B)),
        rect(780.0, 530.0, 210.0, 180.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(frame)]).unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let before = work.layout().bounds;
    let after = rect(0.0, 0.0, 520.0, 350.0);
    let rebased = work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.config_mut().surface_padding = EdgeInsets::uniform(30.0);
            core.rebase_floating_bounds(
                MAIN_SURFACE,
                before,
                after,
                dockspace::FloatingRebaseMode::Proportional,
            )
            .unwrap();
            core.floating_bounds(MAIN_SURFACE, FLOAT).unwrap()
        })
    });
    work.ui.simulate_resize(size(px(520.0), px(350.0)));
    work.frame();
    let layout = work.layout();
    assert_eq!(layout.padded_bounds, rect(30.0, 30.0, 460.0, 290.0));
    assert_eq!(layout.contained[0].outer_bounds, rebased);
    assert_eq!(
        work.read(|ws| ws.dockspace().floating_bounds(MAIN_SURFACE, FLOAT)),
        Some(rebased)
    );
    assert!(
        layout.contained[0]
            .title_bounds
            .intersect(layout.padded_bounds)
            .is_some()
    );
}
