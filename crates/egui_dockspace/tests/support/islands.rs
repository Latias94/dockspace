//! End-to-end checks for elevated drawers and shared chrome hit geometry.
use super::*;
use dockspace::{DragHoverState, EdgeDockMode, SurfaceHitOwner, TabBarVisibility};
use dockspace_chrome::{HeaderActionId, TabStripDropHit};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const E: ItemId = ItemId::const_new::<5>();
const DRAWER: RootId = RootId::const_new::<10>();

fn fixture(
    drawer: DockNode,
    policy: DockPolicy,
    mode: EdgeDockMode,
    open: bool,
) -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let main = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([A, B]), DockNode::tabs([C])],
    )
    .unwrap();
    let edge = EdgeDockSpec::new(DockSide::Left, DockRoot::new(DRAWER, drawer), 372.0)
        .with_collapsed_strip(26.0)
        .with_open(open)
        .with_collapsible(!open)
        .with_mode(mode);
    let surface =
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main)).with_edge_dock(edge);
    let mut ws = EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), policy).unwrap();
    #[cfg(feature = "motion")]
    ws.set_motion_settings(dockspace::MotionSettings {
        mode: dockspace::MotionMode::Off,
        ..Default::default()
    });
    ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
    ws.dockspace_mut().config_mut().hover_tab_dwell = Duration::from_millis(80);
    let mut viewer = TestViewer::new(&[
        (A, "One"),
        (B, "Two"),
        (C, "Source"),
        (D, "One"),
        (E, "Two"),
    ]);
    let mut h = HeadlessHarness::new(720.0, 420.0);
    h.step_idle(&mut ws, &mut viewer);
    h.step_idle(&mut ws, &mut viewer);
    (ws, viewer, h)
}

fn drawer(ws: &EguiDockWorkspace) -> &dockspace::SolvedEdgeDock {
    &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0]
}

fn action(ws: &EguiDockWorkspace, id: HeaderActionId) -> Pos2 {
    let node = drawer(ws).tree.as_ref().unwrap().tabs[0].node;
    rect_center(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .action_bounds(id)
            .unwrap(),
    )
}

fn press(h: &mut HeadlessHarness, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, pos: Pos2) {
    h.step(
        ws,
        viewer,
        vec![Event::PointerMoved(pos)],
        Modifiers::NONE,
        0.02,
    );
    h.step(
        ws,
        viewer,
        vec![primary_button(pos, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
}

#[test]
fn panel_menu_survives_press_and_both_routes_toggle_a_noncollapsible_drawer() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default(),
        EdgeDockMode::Docked,
        true,
    );
    let pos = action(&ws, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, pos);
    let frame = h.step_idle(&mut ws, &mut viewer);
    let toggle = text_center(&frame, "Float as Island").expect("panel menu remained open");
    h.click(&mut ws, &mut viewer, toggle);
    h.step_idle(&mut ws, &mut viewer);
    assert!(drawer(&ws).is_island());
    assert_eq!(
        ws.last_layout(MAIN_SURFACE).unwrap().main_bounds.width(),
        720.0
    );
    let pin = action(&ws, HeaderActionId::Pin);
    h.click(&mut ws, &mut viewer, pin);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(drawer(&ws).mode, EdgeDockMode::Docked);
    assert_eq!(h.ctx.layer_id_at(pin), Some(viewer.pane_ids[&A].1));
}

#[test]
fn restricted_drawers_omit_mode_actions_without_reserving_header_space() {
    for locked in [false, true] {
        let (mut ws, mut viewer, mut h) = restricted_drawer(DockNode::tabs([D]), locked);
        let node = drawer(&ws).tree.as_ref().unwrap().tabs[0].node;
        let strip = ws.last_tab_strip(MAIN_SURFACE, node).unwrap();
        assert!(strip.action_bounds(HeaderActionId::Pin).is_none());
        assert!(!strip.hidden_actions.contains(&HeaderActionId::Pin));
        assert!(
            strip
                .action_bounds(HeaderActionId::CollapseDrawer)
                .is_some()
        );
        let used = strip.viewport.width()
            + strip
                .trailing_actions
                .iter()
                .map(|a| a.bounds.width())
                .sum::<f64>();
        assert!((strip.header_bounds.width() - used).abs() < 0.01);

        let menu = action(&ws, HeaderActionId::PaneMenu);
        h.click(&mut ws, &mut viewer, menu);
        let output = h.step_idle(&mut ws, &mut viewer);
        assert!(text_center(&output, "Float as Island").is_none());
        assert!(text_center(&output, "Dock to Edge").is_none());
        assert!(text_center(&output, "Zoom").is_some());
        assert!(text_center(&output, "Collapse drawer").is_some());
    }
}

#[test]
fn locked_drawer_can_be_dragged_closed_and_reopened_from_the_strip() {
    let (mut ws, mut viewer, mut h) = restricted_drawer(DockNode::tabs([D]), true);
    let original = ws.dockspace().edge_dock_size(MAIN_SURFACE, DockSide::Left);
    let handle = rect_center(drawer(&ws).resize_handle.unwrap());
    let end = Pos2::new(1.0, handle.y);
    press(&mut h, &mut ws, &mut viewer, handle);
    for event in [
        Event::PointerMoved(end),
        primary_button(end, false, Modifiers::NONE),
    ] {
        h.step(&mut ws, &mut viewer, vec![event], Modifiers::NONE, 0.016);
    }
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.5);
    assert!(drawer(&ws).can_expand());
    let rail = rect_center(drawer(&ws).collapsed_strip_bounds.unwrap());
    h.click(&mut ws, &mut viewer, rail);
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.5);
    assert!(drawer(&ws).open && drawer(&ws).can_collapse());
    assert_eq!(
        ws.dockspace().edge_dock_size(MAIN_SURFACE, DockSide::Left),
        original
    );
    let collapse = action(&ws, HeaderActionId::CollapseDrawer);
    h.click(&mut ws, &mut viewer, collapse);
    assert!(
        !ws.dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Left)
    );
}

#[test]
fn restricted_bare_drawers_leave_the_mode_button_area_to_the_pane() {
    for locked in [false, true] {
        let (mut ws, mut viewer, mut h) = restricted_drawer(DockNode::pane(D), locked);
        let output = h.step_idle(&mut ws, &mut viewer);
        let bounds = drawer(&ws).bounds;
        let center = Pos2::new(bounds.x() as f32 + 13.0, bounds.max().y() as f32 - 13.0);
        assert!(!painted_rects(&output).any(|shape| shape.rect.center() == center));
    }
}

fn restricted_drawer(
    node: DockNode,
    locked: bool,
) -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let edge = EdgeDockSpec::new(DockSide::Left, DockRoot::new(DRAWER, node), 140.0)
        .with_collapsed_strip(24.0);
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::tabs([A])))
        .with_edge_dock(edge);
    let mut layout = DockLayout::new([surface]).unwrap();
    if !locked {
        let policy = dockspace::EdgeDockPolicy {
            allow_mode_change: false,
            ..dockspace::EdgeDockPolicy::default_for(DockSide::Left)
        };
        assert!(
            layout
                .apply_edge_dock_policy(MAIN_SURFACE, DockSide::Left, policy)
                .unwrap()
        );
    }
    let mut ws = EguiDockWorkspace::new(
        layout,
        DockPolicy {
            locked,
            allow_resizing: true,
            allow_edge_dock_toggle: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(A, "Main"), (D, "Drawer")]);
    let mut h = HeadlessHarness::new(480.0, 320.0);
    h.step_idle(&mut ws, &mut viewer);
    (ws, viewer, h)
}

#[test]
fn mode_button_stays_reachable_on_bare_hidden_and_collapsed_drawers() {
    for (node, open) in [
        (DockNode::pane(D), true),
        (DockNode::tabs([D]), true),
        (DockNode::tabs([D]), false),
    ] {
        let policy = DockPolicy {
            tab_bar_visibility: TabBarVisibility::Hidden,
            ..Default::default()
        };
        let (mut ws, mut viewer, mut h) = fixture(node, policy, EdgeDockMode::Docked, open);
        for mode in [EdgeDockMode::Island, EdgeDockMode::Docked] {
            let bounds = drawer(&ws).bounds;
            let button = Pos2::new(bounds.x() as f32 + 13.0, bounds.max().y() as f32 - 13.0);
            h.click(&mut ws, &mut viewer, button);
            h.step_idle(&mut ws, &mut viewer);
            assert_eq!(drawer(&ws).mode, mode);
            assert_eq!(drawer(&ws).open, open);
        }
    }
}

#[test]
fn island_owns_overlapping_tabs_scroll_splitter_and_dwell() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default(),
        EdgeDockMode::Island,
        true,
    );
    let left = main_tree(&ws).tabs[0].node;
    let right = main_tree(&ws).tabs[1].node;
    let edge = drawer(&ws).tree.as_ref().unwrap().tabs[0].node;
    let target = tab_body_center(&ws, MAIN_SURFACE, edge, E.into());
    assert_eq!(target, tab_body_center(&ws, MAIN_SURFACE, left, B.into()));
    assert_ne!(viewer.pane_ids[&A].1, viewer.pane_ids[&D].1);
    assert_eq!(h.ctx.layer_id_at(target), Some(viewer.pane_ids[&D].1));
    h.click(&mut ws, &mut viewer, target);
    assert_eq!(
        drawer(&ws).tree.as_ref().unwrap().tabs[0].selected,
        Some(E.into())
    );
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(A.into()));
    viewer.scrollable.extend([A, E]);
    h.step_idle(&mut ws, &mut viewer);
    let seam = rect_center(main_tree(&ws).splitters[0].hit_bounds);
    assert!(
        drawer(&ws)
            .bounds
            .contains(main_tree(&ws).splitters[0].hit_bounds.center())
    );
    h.step(
        &mut ws,
        &mut viewer,
        wheel_down(Pos2::new(120.0, 140.0)),
        Modifiers::NONE,
        0.05,
    );
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.scroll_offsets[&A], 0.0);
    assert!(viewer.scroll_offsets[&E] > 0.0);
    press(&mut h, &mut ws, &mut viewer, seam);
    let moved = seam - Vec2::new(50.0, 0.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(moved)],
        Modifiers::NONE,
        0.03,
    );
    assert!(!ws.dockspace().is_resizing());
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(moved, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.03,
    );
    assert_eq!(rect_center(main_tree(&ws).splitters[0].hit_bounds), seam);
    let first = tab_body_center(&ws, MAIN_SURFACE, edge, D.into());
    h.click(&mut ws, &mut viewer, first);
    let start = tab_body_center(&ws, MAIN_SURFACE, right, C.into());
    press(&mut h, &mut ws, &mut viewer, start);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(target)],
        Modifiers::NONE,
        0.02,
    );
    let overlay = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap();
    assert_eq!(
        overlay.target_owner,
        Some(SurfaceHitOwner::IslandEdge(DRAWER))
    );
    assert_eq!(overlay.tab_gap.as_ref().unwrap().tabs_node, edge);
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.2);
    assert_eq!(
        drawer(&ws).tree.as_ref().unwrap().tabs[0].selected,
        Some(E.into())
    );
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(A.into()));
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(target, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.03,
    );
    assert_eq!(ws.dockspace().item_location(C).unwrap().root, DRAWER);
}

#[test]
fn blocked_action_clears_drag_and_distinguishes_policy_feedback() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default().with_contained_floating(false),
        EdgeDockMode::Island,
        true,
    );
    let start = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[1].node, C.into());
    let edge = drawer(&ws).tree.as_ref().unwrap().tabs[0].node;
    let strip = ws.last_tab_strip(MAIN_SURFACE, edge).unwrap();
    let pin = strip.action_bounds(HeaderActionId::Pin).unwrap();
    assert_eq!(strip.drop_hit_at(pin.center()), TabStripDropHit::Blocked);
    let point = rect_center(pin);
    press(&mut h, &mut ws, &mut viewer, start);
    let rejected = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(210.0, 200.0))],
        Modifiers::SHIFT,
        0.02,
    );
    assert_eq!(
        ws.dockspace().active_drag_hover_state(),
        Some(DragHoverState::PolicyRejected)
    );
    assert_eq!(
        rejected.platform_output.cursor_icon,
        egui::CursorIcon::NoDrop
    );
    assert!(text_center(&rejected, "Cannot float · Release Shift to dock").is_some());
    let frame = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(point)],
        Modifiers::NONE,
        0.02,
    );
    assert_eq!(
        ws.dockspace().active_drag_hover_state(),
        Some(DragHoverState::OwnChrome)
    );
    assert_eq!(frame.platform_output.cursor_icon, egui::CursorIcon::Default);
    assert!(text_center(&frame, "Drop rejected by policy").is_none());
    assert!(ws.dockspace().next_timer_deadline().is_none());
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(point, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
    assert_eq!(ws.dockspace().item_location(C).unwrap().root, MAIN_ROOT);
    assert!(drawer(&ws).is_island());
}

#[test]
fn narrow_overflow_uses_visible_host_plane_and_selects_instead_of_closing() {
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([A, B, C, D, E])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(A, "First"), (B, "Second")]);
    let mut h = HeadlessHarness::new(340.0, 300.0);
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let opener = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .overflow_menu
            .unwrap(),
    );
    let plane = Rect::from_min_size(Pos2::new(opener.x - 15.0, 8.0), Vec2::new(30.0, 126.0));
    let mut frame = |events| {
        h.frame(events, Modifiers::NONE, 0.25, |ui| {
            ui.set_clip_rect(plane);
            ws.show(ui, &mut viewer);
        })
    };
    frame(vec![Event::PointerMoved(opener)]);
    frame(vec![primary_button(opener, true, Modifiers::NONE)]);
    frame(vec![primary_button(opener, false, Modifiers::NONE)]);
    let output = frame(vec![]);
    let popup = painted_rects(&output)
        .find(|r| r.fill == style.theme.popups.bg && r.rect.height() > 60.0)
        .expect("overflow popup")
        .rect;
    assert!(plane.contains_rect(popup), "{plane:?} {popup:?}");
    assert_eq!(popup.width(), 30.0);
    let row = Pos2::new(popup.center().x + 7.0, popup.min.y + 4.0 + 26.0 + 13.0);
    frame(vec![Event::PointerMoved(row)]);
    frame(vec![primary_button(row, true, Modifiers::NONE)]);
    frame(vec![primary_button(row, false, Modifiers::NONE)]);
    frame(vec![]);
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(B.into()));
    assert!(ws.dockspace().is_item_open(B));
}

#[test]
fn wide_gutter_paints_only_the_centered_solved_divider() {
    for thickness in [0.0, 3.0] {
        let layout = DockLayout::single(
            DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([A]), DockNode::tabs([B])])
                .unwrap(),
        );
        let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
        let style =
            EguiDockStyle::default().customize(|style| style.theme.splitters.idle = Color32::GREEN);
        ws.set_style(style.clone());
        let config = ws.dockspace_mut().config_mut();
        config.pane_gap = 19.0;
        config.splitter_thickness = thickness;
        let mut viewer = TestViewer::new(&[]);
        let mut h = HeadlessHarness::new(721.0, 480.0);
        let frame = h.step_idle(&mut ws, &mut viewer);
        let divider = main_tree(&ws).splitters[0].draw_bounds;
        assert_eq!(divider.center().x(), 360.5);
        assert_eq!(divider.width(), thickness);
        let lines = painted_rects(&frame)
            .filter(|s| s.fill == style.theme.splitters.idle && s.rect.height() > 470.0)
            .map(|s| s.rect)
            .collect::<Vec<_>>();
        if thickness == 0.0 {
            assert_eq!(lines, [] as [Rect; 0]);
        } else {
            assert_eq!(lines, [docked_rect(divider, Pos2::ZERO)]);
        }
        assert!(
            painted_rects(&frame)
                .any(|s| s.fill == style.theme.surfaces.pane && s.corner_radius.nw > 0)
        );
    }
}

#[test]
fn pending_reveal_survives_a_zero_width_tab_viewport() {
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([A, B, C, D, E])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut h = HeadlessHarness::new(20.0, 320.0);
    let mut viewer = TestViewer::new(&[]);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    ws.dockspace_mut().select_tab(node, E.into()).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .viewport
            .width(),
        0.0
    );
    h.screen.max.x = 280.0;
    h.step_idle(&mut ws, &mut viewer);
    let strip = ws.last_tab_strip(MAIN_SURFACE, node).unwrap();
    assert!(strip.scroll_offset > 0.0);
    assert!(
        strip
            .tabs
            .iter()
            .any(|tab| tab.key == E.into() && tab.visible_bounds.width() > 0.0)
    );
}

#[test]
fn a_new_island_stays_below_existing_floats_and_resizes_without_moving_main() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default(),
        EdgeDockMode::Docked,
        true,
    );
    let tool = ItemId::const_new::<6>();
    let bounds = LogicalRect::new(50.0, 0.0, 210.0, 180.0).unwrap();
    let id = ws
        .dockspace_mut()
        .add_floating_item(tool, MAIN_SURFACE, bounds, None)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    ws.dockspace_mut()
        .toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let node = drawer(&ws).tree.as_ref().unwrap().tabs[0].node;
    let covered = tab_body_center(&ws, MAIN_SURFACE, node, E.into());
    assert_eq!(h.ctx.layer_id_at(covered), Some(viewer.pane_ids[&tool].1));
    h.click(&mut ws, &mut viewer, covered);
    assert_eq!(
        drawer(&ws).tree.as_ref().unwrap().tabs[0].selected,
        Some(D.into())
    );
    let main = ws.last_layout(MAIN_SURFACE).unwrap().main_bounds;
    let handle = rect_center(drawer(&ws).resize_handle.unwrap()) + Vec2::X;
    assert_eq!(h.ctx.layer_id_at(handle), Some(viewer.pane_ids[&D].1));
    let before = drawer(&ws).bounds.width();
    press(&mut h, &mut ws, &mut viewer, handle);
    let end = handle - Vec2::new(52.0, 0.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(end)],
        Modifiers::NONE,
        0.02,
    );
    assert!(ws.dockspace().is_resizing());
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(end, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
    assert!(drawer(&ws).bounds.width() < before);
    assert_eq!(ws.last_layout(MAIN_SURFACE).unwrap().main_bounds, main);
    let committed = ws.dockspace().floating_bounds(MAIN_SURFACE, id);
    ws.dockspace_mut().config_mut().surface_padding = dockspace::EdgeInsets::uniform(32.0);
    h.step_idle(&mut ws, &mut viewer);
    let layout = ws.last_layout(MAIN_SURFACE).unwrap();
    assert_eq!(
        layout.contained[0].outer_bounds.y(),
        layout.padded_bounds.y()
    );
    assert_eq!(ws.dockspace().floating_bounds(MAIN_SURFACE, id), committed);
}

#[test]
fn native_identity_overrides_overlapping_editor_bounds() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::single_window(),
        EdgeDockMode::Island,
        true,
    );
    let start = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[1].node, C.into());
    press(&mut h, &mut ws, &mut viewer, start);
    let desktop = PhysicalRect::new(0.0, 0.0, 720.0, 420.0).unwrap();
    let one = ScaleFactor::new(1.0).unwrap();
    let viewport = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        desktop,
        desktop,
        main_tree(&ws).bounds.unwrap(),
        one,
        one,
        true,
    );
    for (own, foreign, state, icon, label) in [
        (
            true,
            false,
            DragHoverState::OwnChrome,
            egui::CursorIcon::Default,
            None,
        ),
        (
            false,
            true,
            DragHoverState::ForeignWindow,
            egui::CursorIcon::NoDrop,
            Some("Over another window"),
        ),
        (
            false,
            false,
            DragHoverState::OutsideWorkspace,
            egui::CursorIcon::Grabbing,
            Some("Outside workspace"),
        ),
    ] {
        ws.set_desktop_drag_sampler(move || {
            Some(DesktopDragInput {
                cursor: PhysicalPoint::new(if own || foreign { 250.0 } else { 900.0 }, 120.0)
                    .unwrap(),
                hovered_surface: None,
                hovered_local_pos: None,
                over_foreign_window: foreign,
                over_own_chrome: own,
                monitors: vec![],
                viewports: vec![viewport],
            })
        });
        let output = h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(Pos2::new(250.0, 120.0))],
            Modifiers::NONE,
            0.02,
        );
        assert_eq!(ws.dockspace().active_drag_hover_state(), Some(state));
        assert_eq!(output.platform_output.cursor_icon, icon);
        if let Some(label) = label {
            assert!(text_center(&output, label).is_some());
        }
    }
}

#[test]
fn right_and_middle_clicks_on_island_never_touch_the_tab_beneath() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default(),
        EdgeDockMode::Island,
        true,
    );
    let position = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, B.into());
    h.right_click(&mut ws, &mut viewer, position);
    let menu = h.step_idle(&mut ws, &mut viewer);
    assert!(text_center(&menu, "Dock to Edge").is_some());
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
    h.middle_click(&mut ws, &mut viewer, position);
    assert!(!ws.dockspace().is_item_open(E));
    assert!(ws.dockspace().is_item_open(B));
}

#[test]
fn own_chrome_rejection_survives_same_frame_release_and_pointer_gone() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([A, B]), DockNode::tabs([C])],
        )
        .unwrap(),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(A, "A"), (B, "B"), (C, "C")]);
    let mut h = HeadlessHarness::new(720.0, 480.0);
    h.step_idle(&mut ws, &mut viewer);
    let start = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, B.into());
    let target = rect_center(main_tree(&ws).tabs[1].bounds);
    press(&mut h, &mut ws, &mut viewer, start);
    let before = ws.dockspace().to_layout();
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(start.x + 20.0, start.y))],
        Modifiers::NONE,
        0.02,
    );
    assert!(ws.dockspace().is_dragging());
    let desktop = PhysicalRect::new(0.0, 0.0, 720.0, 480.0).unwrap();
    let one = ScaleFactor::new(1.0).unwrap();
    let viewport = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        desktop,
        desktop,
        main_tree(&ws).bounds.unwrap(),
        one,
        one,
        true,
    );
    ws.set_desktop_drag_sampler(move || {
        Some(DesktopDragInput {
            cursor: PhysicalPoint::new(f64::from(target.x), f64::from(target.y)).unwrap(),
            hovered_surface: Some(MAIN_SURFACE),
            hovered_local_pos: Some(
                dockspace::LogicalPoint::new(f64::from(target.x), f64::from(target.y)).unwrap(),
            ),
            over_foreign_window: false,
            over_own_chrome: true,
            monitors: vec![],
            viewports: vec![viewport],
        })
    });
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(target),
            primary_button(target, false, Modifiers::NONE),
            Event::PointerGone,
        ],
        Modifiers::NONE,
        0.02,
    );
    assert!(!ws.dockspace().is_dragging());
    assert_eq!(ws.dockspace().to_layout(), before);
}

#[test]
fn external_drag_respects_desktop_own_chrome_sampler() {
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(A, "A"), (B, "B")]);
    let mut h = HeadlessHarness::new(720.0, 480.0);
    h.step_idle(&mut ws, &mut viewer);
    let desktop = PhysicalRect::new(0.0, 0.0, 720.0, 480.0).unwrap();
    let one = ScaleFactor::new(1.0).unwrap();
    let viewport = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        desktop,
        desktop,
        main_tree(&ws).bounds.unwrap(),
        one,
        one,
        true,
    );
    ws.set_desktop_drag_sampler(move || {
        Some(DesktopDragInput {
            cursor: PhysicalPoint::new(200.0, 200.0).unwrap(),
            hovered_surface: Some(MAIN_SURFACE),
            hovered_local_pos: Some(dockspace::LogicalPoint::new(200.0, 200.0).unwrap()),
            over_foreign_window: false,
            over_own_chrome: true,
            monitors: vec![],
            viewports: vec![viewport],
        })
    });
    ws.begin_external_drag(MAIN_SURFACE, "External").unwrap();
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(200.0, 200.0))],
        Modifiers::NONE,
        0.02,
    );
    assert_eq!(ws.finish_external_drag(), None);
}

#[test]
fn programmatic_focus_skips_fully_occluded_pane() {
    let (mut ws, mut viewer, mut h) = fixture(
        DockNode::tabs([D]),
        DockPolicy::default(),
        EdgeDockMode::Island,
        true,
    );
    ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
    ws.dockspace_mut()
        .set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 720.0)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    viewer.focused_items.clear();
    ws.dockspace_mut().activate_item(A).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert!(
        !viewer.focused_items.contains(&A),
        "fully occluded main pane must not receive viewer.on_focus"
    );
}

#[test]
fn square_cards_and_islands_preserve_explicit_zero() {
    let (mut workspace, mut viewer, mut harness) = fixture(
        DockNode::tabs([D, E]),
        DockPolicy::default(),
        EdgeDockMode::Island,
        true,
    );
    workspace.dockspace_mut().config_mut().pane_gap = 17.0;
    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.metrics.container_radius = CornerRadius::same(12);
        style.metrics.card_radius = CornerRadius::ZERO;
        style.metrics.island_radius = CornerRadius::ZERO;
        style.theme.surfaces.card = Color32::GREEN;
        style.theme.drawers.island_bg = Color32::YELLOW;
    }));
    let frame = harness.step_idle(&mut workspace, &mut viewer);
    for color in [Color32::GREEN, Color32::YELLOW] {
        let mut fills = painted_rects(&frame)
            .filter(|shape| shape.fill == color)
            .peekable();
        assert!(fills.peek().is_some());
        assert!(fills.all(|shape| shape.corner_radius == CornerRadius::ZERO));
    }
}
