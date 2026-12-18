use super::*;
use dockspace_chrome::TabStripHit;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();

fn tabs(direction: LayoutDirection) -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let items = (1..=12).map(|n| ItemId::try_new(n).unwrap());
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs(items)),
        DockPolicy::default(),
    )
    .unwrap();
    ws.set_direction(direction);
    let mut style = EguiDockStyle::default();
    style.metrics.tab_strip.reserve_close_slot = false;
    ws.set_style(style);
    let mut h = HeadlessHarness::new(460.0, 350.0);
    let mut viewer = TestViewer::new(&[(A, "First"), (B, "Second")]);
    h.step_idle(&mut ws, &mut viewer);
    (ws, viewer, h)
}

fn strip(ws: &EguiDockWorkspace) -> &dockspace_chrome::SolvedTabStrip {
    ws.last_tab_strip(MAIN_SURFACE, main_tree(ws).tabs[0].node)
        .unwrap()
}

fn scroll(
    ws: &mut EguiDockWorkspace,
    viewer: &mut TestViewer,
    h: &mut HeadlessHarness,
    delta: Vec2,
) -> FullOutput {
    let pointer = rect_center(strip(ws).viewport);
    h.frame(
        vec![Event::PointerMoved(pointer)],
        Modifiers::NONE,
        0.016,
        |ui| {
            ui.input_mut(|i| i.smooth_scroll_delta = delta);
            ws.show(ui, viewer);
        },
    );
    h.step_idle(ws, viewer)
}

#[test]
fn dirty_read_only_tab_reserves_visible_dot_without_close_hit() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    viewer.non_closable.insert(A);
    viewer.dirty.insert(A);
    let out = h.step_idle(&mut ws, &mut viewer);
    let tab = &strip(&ws).tabs[0];
    let slot = tab.trailing_slot().unwrap();
    assert!(tab.close_slot().is_none());
    assert_eq!(
        strip(&ws).hit_test(slot.center()),
        Some(TabStripHit::TabBody(A.into()))
    );
    let dot = EguiDockStyle::default().theme.tabs.dirty_dot;
    assert!(out.shapes.iter().any(|s| {
        matches!(&s.shape, egui::Shape::Circle(c)
            if c.center == rect_center(slot.layout_bounds) && c.fill == dot)
    }));
}

#[test]
fn scrolling_clips_close_and_dirty_icons_without_moving_their_centers() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for dirty in [false, true] {
            let (mut ws, mut viewer, mut h) = tabs(direction);
            if dirty {
                viewer.dirty.insert(A);
            }
            let slot = strip(&ws).tabs[0].close_slot().unwrap();
            let offset = (slot.center().x() - strip(&ws).viewport.x())
                .min(strip(&ws).viewport.max().x() - slot.center().x())
                as f32
                - 2.0;
            let delta = if direction == LayoutDirection::Rtl {
                Vec2::X * offset
            } else {
                -Vec2::X * offset
            };
            let out = scroll(&mut ws, &mut viewer, &mut h, delta);
            assert!((strip(&ws).scroll_offset - f64::from(offset)).abs() < 0.01);
            let slot = strip(&ws).tabs[0].close_slot().unwrap();
            let center = rect_center(slot.layout_bounds);
            let clip = docked_rect(slot.visible_bounds.unwrap(), Pos2::ZERO);
            assert!(clip.center().distance(center) > 1.0);
            assert!(
                out.shapes.iter().any(|s| s.clip_rect == clip
                    && match &s.shape {
                        egui::Shape::Circle(c) if dirty => c.center.distance(center) < 0.1,
                        egui::Shape::LineSegment { points, .. } if !dirty =>
                            points[0].lerp(points[1], 0.5).distance(center) < 0.1,
                        _ => false,
                    }),
                "{direction:?} {dirty} {center:?} {clip:?}"
            );
            scroll(&mut ws, &mut viewer, &mut h, -Vec2::Y * 10.0);
            assert!((strip(&ws).scroll_offset - f64::from(offset) - 10.0).abs() < 0.01);
        }
    }
}

#[test]
fn rtl_layout_grid_and_text_are_anchored_to_their_own_slots() {
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        A.into(),
        DockNode::pane(B).named_tab("Compare"),
    ]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    ws.set_direction(LayoutDirection::Rtl);
    let mut h = HeadlessHarness::new(600.0, 360.0);
    let out = h.step_idle(&mut ws, &mut TestViewer::new(&[]));
    let tab = &strip(&ws).tabs[1];
    let icon = rect_center(tab.leading_slot().unwrap().layout_bounds);
    let label = docked_rect(tab.label_slot().layout_bounds, Pos2::ZERO);
    assert!(icon.x > label.max.x);
    assert_eq!(
        painted_rects(&out)
            .filter(|r| r.rect.center().distance(icon) < 5.0)
            .count(),
        4
    );
    assert!(out.shapes.iter().any(|s| {
        matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Compare"
            && (t.pos.x + t.galley.size().x - label.max.x).abs() < 1.0)
    }));
}

#[test]
fn rtl_popup_mirrors_check_label_and_close_and_preserves_narrow_text() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Rtl);
    let anchor = rect_center(strip(&ws).overflow_menu.unwrap());
    h.click(&mut ws, &mut viewer, anchor);
    let out = h.step_idle(&mut ws, &mut viewer);
    let (label, clip) = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t)
                if t.galley.text() == "First"
                    && s.clip_rect.width() > 100.0
                    && (s.clip_rect.height() - 26.0).abs() < 0.01 =>
            {
                Some((t, s.clip_rect))
            }
            _ => None,
        })
        .expect("popup label");
    assert!((label.pos.x + label.galley.size().x - clip.max.x).abs() < 1.0);
    assert!(
        out.shapes
            .iter()
            .any(|s| matches!(s.shape, egui::Shape::LineSegment { .. })
                && s.clip_rect.min.x > clip.max.x
                && (s.clip_rect.center().y - clip.center().y).abs() < 0.01)
    );
    for width in [47.0, 48.0, 50.0, 54.0, 55.0] {
        h.screen.max.x = width;
        let out = h.step_idle(&mut ws, &mut viewer);
        assert!(
            out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Second")
                    && s.clip_rect.is_positive()
                    && s.clip_rect.width() <= width
                    && (s.clip_rect.height() - 26.0).abs() < 0.01
            ),
            "width {width}"
        );
    }
    h.screen.max.x = 460.0;
    h.step_idle(&mut ws, &mut viewer);
    h.click(&mut ws, &mut viewer, clip.left_center() - Vec2::X * 16.0);
    assert!(ws.dockspace().item_location(A).is_none());
}

#[test]
fn rtl_horizontal_drawers_reserve_mode_pill_and_obey_toggle_policy() {
    for side in [DockSide::Top, DockSide::Bottom] {
        for allow in [false, true] {
            let edge = EdgeDockSpec::new(
                side,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([B])),
                140.0,
            )
            .with_open(false)
            .with_collapsible(false)
            .with_collapsed_strip(26.0);
            let surface =
                DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::tabs([A])))
                    .with_edge_dock(edge);
            let policy = DockPolicy {
                allow_edge_dock_toggle: allow,
                ..Default::default()
            };
            let mut ws =
                EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), policy).unwrap();
            ws.set_direction(LayoutDirection::Rtl);
            let style = EguiDockStyle::default();
            ws.set_style(style.clone());
            let mut h = HeadlessHarness::new(520.0, 420.0);
            let title = "Drawer".repeat(40);
            let mut viewer = TestViewer::new(&[(B, &title)]);
            let out = h.step_idle(&mut ws, &mut viewer);
            let dock = &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0];
            let rail = docked_rect(dock.collapsed_strip_bounds.unwrap(), Pos2::ZERO);
            let pill = painted_rects(&out)
                .find(|r| {
                    r.fill == style.theme.drawers.mode_pill_bg
                        && (r.rect.width() - 20.0).abs() < 0.01
                        && rail.contains_rect(r.rect)
                })
                .unwrap()
                .rect;
            assert!(pill.center().x < rail.center().x);
            assert!(out.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == title
                    && (t.pos.x + t.galley.size().x - s.clip_rect.max.x).abs() < 1.0)
                    && s.clip_rect.min.x > pill.max.x
            }));
            h.click(&mut ws, &mut viewer, rail.center());
            assert_eq!(ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side), allow);
        }
    }
}

#[test]
fn rtl_embedded_header_retains_grip_and_dock_back_at_small_widths() {
    for width in [32.0, 360.0] {
        let placement =
            ViewportPlacement::logical(PhysicalRect::new(0.0, 46.0, width, 180.0).unwrap(), 1.0)
                .unwrap();
        let mut layout = pop_out_placement_layout(Some(placement));
        layout.surfaces[0].main = Some(DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A])));
        let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
        ws.set_direction(LayoutDirection::Rtl);
        let style = EguiDockStyle::default();
        ws.set_style(style.clone());
        let mut viewer = TestViewer::new(&[(A, "Host"), (B, "Child")]);
        let mut h = HeadlessHarness::new(if width < 40.0 { 50.0 } else { 800.0 }, 520.0);
        h.ctx.set_embed_viewports(true);
        h.step_idle(&mut ws, &mut viewer);
        let out = h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.3);
        let header = painted_rects(&out)
            .find(|r| r.fill == style.theme.floating.title_bg_frontmost)
            .unwrap()
            .rect;
        if width < 40.0 {
            assert!(header.width() < 40.0, "{header:?}");
        } else {
            assert!(out.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if header.contains(t.pos)
                    && (t.pos.x + t.galley.size().x - header.max.x + 10.0).abs() < 1.0)
                    && s.clip_rect.is_positive()
            }));
        }
        let pos = header.left_center() + Vec2::X * if width < 40.0 { 10.0 } else { 30.0 };
        assert!(h.screen.contains(pos), "{pos:?} {header:?}");
        assert!(
            ws.dockspace()
                .can_dock_back(SurfaceId::const_new::<2>())
                .is_ok()
        );
        h.click(&mut ws, &mut viewer, pos);
        assert_eq!(
            ws.dockspace().item_location(B).unwrap().surface,
            MAIN_SURFACE,
            "{pos:?} {header:?}"
        );
    }
}

#[test]
fn rtl_floating_preview_places_badge_before_right_aligned_title() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Rtl);
    let start = rect_center(strip(&ws).tabs[1].text_bounds());
    for event in [
        Event::PointerMoved(start),
        Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::SHIFT,
        },
    ] {
        h.step(&mut ws, &mut viewer, vec![event], Modifiers::SHIFT, 0.016);
    }
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(270.0, 140.0))],
        Modifiers::SHIFT,
        0.016,
    );
    let out = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(310.0, 140.0))],
        Modifiers::SHIFT,
        0.016,
    );
    let preview = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap()
        .floating_preview
        .unwrap();
    let badge = painted_rects(&out)
        .find(|r| {
            r.fill
                == EguiDockStyle::default()
                    .theme
                    .overlays
                    .floating_preview_badge_bg
                && (r.rect.width() - 43.0).abs() < 0.01
        })
        .expect("floating preview badge")
        .rect;
    assert!((badge.center().x - preview.x() as f32 - 29.0).abs() < 0.1);
    assert!(out.shapes.iter().any(|s| {
        matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Second"
            && (t.pos.x + t.galley.size().x - preview.max().x() as f32 + 10.0).abs() < 1.0)
            && s.clip_rect.min.x > badge.max.x
    }));
}

#[test]
fn pure_egui_zoom_roundtrips_desktop_bounds_across_reopen() {
    let outer = Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(300.0, 240.0));
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        mock_child_viewport_info(
            ctx,
            viewport,
            outer.size(),
            egui::ViewportInfo {
                outer_rect: Some(outer),
                inner_rect: Some(outer),
                native_pixels_per_point: Some(2.0),
                ..Default::default()
            },
        );
    });
    let pop = SurfaceId::const_new::<2>();
    let mut viewer = TestViewer::new(&[(A, "Host"), (B, "Child")]);
    let mut h = HeadlessHarness::new(1600.0, 1200.0);
    h.ctx.set_embed_viewports(false);
    h.ctx.set_zoom_factor(1.5);
    let mut ws =
        EguiDockWorkspace::new(pop_out_placement_layout(None), DockPolicy::default()).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let saved = ws.dockspace().surface_viewport_placement(pop).unwrap();
    let (units, space) = if cfg!(target_os = "macos") {
        (1.5, ViewportCoordinateSpace::Logical)
    } else {
        (3.0, ViewportCoordinateSpace::Physical)
    };
    assert_eq!(saved.coordinate_space, space);
    assert_eq!(saved.scale_factor, 2.0);
    assert_eq!(
        saved.bounds,
        PhysicalRect::new(40.0 * units, 60.0 * units, 300.0 * units, 240.0 * units).unwrap()
    );
    for zoom in [1.5, 1.0] {
        h.ctx.set_zoom_factor(zoom);
        let mut ws =
            EguiDockWorkspace::new(pop_out_placement_layout(Some(saved)), DockPolicy::default())
                .unwrap();
        let out = h.step_idle(&mut ws, &mut viewer);
        let commands = &out.viewport_output[&ws.viewport_id(pop)].commands;
        assert!(
            commands.contains(&ViewportCommand::OuterPosition(outer.min * (1.5 / zoom))),
            "{commands:?}"
        );
        assert!(commands.contains(&ViewportCommand::InnerSize(outer.size() * (1.5 / zoom))));
        assert_eq!(ws.dockspace().surface_viewport_placement(pop), Some(saved));
    }
}
