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
fn dirty_read_only_tab_uses_independent_status_spacing_without_close_buttons() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let (mut ws, mut viewer, mut h) = tabs(direction);
        viewer.non_closable.insert(A);
        viewer.dirty.insert(A);
        let widths = [4.0, 16.0].map(|spacing| {
            let mut style = EguiDockStyle::default();
            style.metrics.tab_strip.close_button_extent = 0.0;
            style.metrics.tab_strip.min_tab_width = 1.0;
            style.metrics.tab_strip.status_slot_spacing = spacing;
            let dot = style.theme.tabs.dirty_dot;
            ws.set_style(style);
            let out = h.step_idle(&mut ws, &mut viewer);
            let tab = &strip(&ws).tabs[0];
            assert!(tab.trailing_slot().is_none());
            let slot = tab.status_slot().unwrap();
            let label = tab.label_slot().layout_bounds;
            let gap = match direction {
                LayoutDirection::Ltr => slot.layout_bounds.x() - label.max().x(),
                LayoutDirection::Rtl => label.x() - slot.layout_bounds.max().x(),
            };
            assert!((gap - spacing).abs() < 0.01);
            let clip = docked_rect(slot.visible_bounds.unwrap(), Pos2::ZERO);
            assert!(out.shapes.iter().any(|s| s.clip_rect == clip
                && matches!(&s.shape, egui::Shape::Circle(c)
                    if c.center == rect_center(slot.layout_bounds) && c.fill == dot)));
            tab.full_bounds.width()
        });
        assert!((widths[1] - widths[0] - 12.0).abs() < 0.01);
    }
}

#[test]
fn scrolled_close_slivers_require_a_visible_center_in_both_directions() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (visible, should_close) in [(1.0, false), (2.0, false), (4.0, false), (10.0, true)] {
            let (mut ws, mut viewer, mut h) = tabs(direction);
            let first = strip(&ws);
            let bounds = first.tabs[0].close_slot().unwrap().layout_bounds;
            let offset = match direction {
                LayoutDirection::Ltr => bounds.max().x() - first.viewport.x(),
                LayoutDirection::Rtl => first.viewport.max().x() - bounds.x(),
            } - visible;
            scroll(&mut ws, &mut viewer, &mut h, -Vec2::Y * offset as f32);
            let slot = strip(&ws).tabs[0].close_slot().unwrap();
            let sliver = slot.visible_bounds.unwrap();
            assert!((sliver.width() - visible).abs() < 0.01);
            assert_eq!(slot.center_visible(), should_close);
            h.click(&mut ws, &mut viewer, rect_center(sliver));
            assert_eq!(
                ws.dockspace().is_item_open(A),
                !should_close,
                "{direction:?} {visible}"
            );
        }
    }
}

#[test]
fn host_clip_blocks_close_on_current_and_presented_strips() {
    for change_metrics in [false, true] {
        let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
        let close = docked_rect(strip(&ws).tabs[0].close_bounds().unwrap(), Pos2::ZERO);
        let mut clip = h.screen;
        clip.max.x = close.left() + 2.0;
        let pos = close.left_center() + Vec2::X;
        for event in [
            Event::PointerMoved(pos),
            primary_button(pos, true, Modifiers::NONE),
        ] {
            if change_metrics && matches!(event, Event::PointerButton { .. }) {
                let mut style = EguiDockStyle::default();
                style.metrics.tab_font_size += 1.0;
                ws.set_style(style);
            }
            h.frame(vec![event], Modifiers::NONE, 0.016, |ui| {
                ui.set_clip_rect(clip);
                ws.show(ui, &mut viewer);
            });
        }
        assert!(ws.dockspace().is_item_open(A));
    }
}

#[test]
fn hovering_a_clipped_inactive_close_does_not_arm_it_for_the_next_frame() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    let close = docked_rect(strip(&ws).tabs[1].close_bounds().unwrap(), Pos2::ZERO);
    let pos = close.left_center() + Vec2::X;
    let mut clip = h.screen;
    clip.max.x = pos.x + 1.0;
    h.frame(
        vec![Event::PointerMoved(pos)],
        Modifiers::NONE,
        0.016,
        |ui| {
            ui.set_clip_rect(clip);
            ws.show(ui, &mut viewer);
        },
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(pos, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(B.into()));
    assert!(ws.dockspace().is_item_open(B));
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
fn narrow_embedded_header_keeps_close_when_docking_is_disabled() {
    let placement =
        ViewportPlacement::logical(PhysicalRect::new(0.0, 46.0, 32.0, 180.0).unwrap(), 1.0)
            .unwrap();
    let policy = DockPolicy {
        allow_docking: false,
        ..Default::default()
    };
    let mut ws = EguiDockWorkspace::new(pop_out_placement_layout(Some(placement)), policy).unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[(A, "Host"), (B, "Child")]);
    // Allow 7 points of window frame on either side of the 32-point header.
    let mut h = HeadlessHarness::new(46.0, 520.0);
    h.ctx.set_embed_viewports(true);
    h.step_idle(&mut ws, &mut viewer);
    let out = h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.3);
    let header = painted_rects(&out)
        .find(|r| r.fill == style.theme.floating.title_bg_frontmost)
        .unwrap()
        .rect;
    assert_eq!(header.width(), 32.0, "{header:?}");
    let close = header.right_center() - Vec2::X * 10.0;
    let diagonals = out.shapes.iter().filter(|s| {
        matches!(&s.shape, egui::Shape::LineSegment { points, .. }
            if points[0].lerp(points[1], 0.5) == close
                && (points[1] - points[0]).abs().min_elem() > 1.0)
    });
    assert_eq!(diagonals.count(), 2);
    h.click(&mut ws, &mut viewer, close);
    assert!(!ws.dockspace().is_item_open(B));
    assert!(ws.dockspace().is_item_open(A));
}

#[test]
fn floating_top_right_boundary_uses_the_corner_cursor_and_resizes_both_axes() {
    let (mut ws, mut viewer, mut h) = floating_title_fixture(LayoutDirection::Ltr, true, 120.0);
    h.step_idle(&mut ws, &mut viewer);
    let frame = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
    let outer = frame.outer_bounds;
    let corner = frame
        .resize_edges
        .iter()
        .find(|s| s.edge == ResizeEdge::TopRight)
        .unwrap();
    let start = Pos2::new(corner.hit_bounds.x() as f32, outer.y() as f32 + 1.0);
    let end = start + Vec2::new(24.0, -16.0);
    let hover = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(start)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(
        hover.platform_output.cursor_icon,
        egui::CursorIcon::ResizeNeSw
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(start, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    let drag = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(end)],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_resizing());
    assert_eq!(
        drag.platform_output.cursor_icon,
        egui::CursorIcon::ResizeNeSw
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(end, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let resized = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].outer_bounds;
    assert_eq!(resized.width(), outer.width() + 24.0);
    assert_eq!(resized.height(), outer.height() + 16.0);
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

#[test]
fn long_first_press_on_overflow_body_cannot_close_the_revealed_tab() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    let bar = strip(&ws);
    let tab = bar.tabs.last().unwrap();
    let key = tab.key;
    let shift = bar.ensure_tab_visible(key) - bar.scroll_offset;
    assert!(shift > 0.0);
    let point = rect_center(tab.close_slot().unwrap().layout_bounds) - Vec2::X * shift as f32;
    let local = dockspace::LogicalPoint::new(f64::from(point.x), f64::from(point.y)).unwrap();
    assert_eq!(bar.hit_test(local), Some(TabStripHit::TabBody(key)));
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(point),
            primary_button(point, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(point, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.250,
    );
    assert_eq!(strip(&ws).hit_test(local), Some(TabStripHit::TabClose(key)));
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(point, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.100,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(point, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(key));
}

#[test]
fn lifted_float_exposes_covered_tab_gaps_and_edge_scroll() {
    let items = (2..=20).map(|n| ItemId::try_new(n).unwrap());
    let main = DockRoot::new(MAIN_ROOT, DockNode::central_tabs(items));
    let float = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([A])).with_title("Tools"),
        LogicalRect::new(0.0, 0.0, 480.0, 200.0).unwrap(),
    );
    let layout =
        DockLayout::new([DockSurface::new(MAIN_SURFACE, main).with_floating(float)]).unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut h = HeadlessHarness::new(480.0, 360.0);
    let mut viewer = TestViewer::new(&[]);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    assert!(
        !ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .has_visible_tab_header(node)
    );
    let start = rect_center(visible_floating_title(&ws));
    let view = strip(&ws).viewport;
    let edge = Pos2::new((view.x() + view.width() - 5.0) as f32, rect_center(view).y);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(start)],
        Modifiers::ALT,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(start, true, Modifiers::ALT)],
        Modifiers::ALT,
        0.016,
    );
    for _ in 0..4 {
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(edge)],
            Modifiers::ALT,
            0.016,
        );
    }
    assert!(ws.dockspace().is_dragging());
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .unwrap()
            .tab_gap
            .is_some()
    );
    assert!(strip(&ws).scroll_offset > 0.0);
}

#[test]
fn locked_tabs_cannot_present_close_targets() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    assert!(strip(&ws).tabs[0].closable);
    ws.dockspace_mut().policy_mut().locked = true;
    h.step_idle(&mut ws, &mut viewer);
    assert!(strip(&ws).tabs.iter().all(|tab| !tab.closable));
}

#[test]
fn floating_shadows_extend_beyond_the_window_inside_the_host_clip() {
    let (mut ws, mut viewer, mut h) = floating_title_fixture(LayoutDirection::Ltr, false, 100.0);
    let frame = h.step_idle(&mut ws, &mut viewer);
    let shadows: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.blur_width > 0.0 => Some((rect.rect, shape.clip_rect)),
            _ => None,
        })
        .collect();
    assert_eq!(shadows.len(), 3);
    for (rect, clip) in shadows {
        assert!(clip.contains_rect(rect) && h.screen.contains_rect(clip));
    }
}

#[test]
fn overflow_opens_opaque_and_only_highlights_navigation_with_inset_corners() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    let mut style = EguiDockStyle::default();
    style.metrics.popup_radius = egui::CornerRadius::same(13);
    style.theme.popups.bg = Color32::from_rgb(55, 66, 77);
    style.theme.popups.item_selected_bg = Color32::from_rgb(7, 8, 9);
    style.theme.popups.item_hover_bg = Color32::from_rgb(77, 88, 99);
    let colors = style.theme.popups.clone();
    ws.set_style(style);
    h.ctx.all_styles_mut(|style| style.animation_time = 5.0);
    h.step_idle(&mut ws, &mut viewer);
    let at = rect_center(strip(&ws).overflow_menu.unwrap());
    h.click(&mut ws, &mut viewer, at);
    let open = h.step_idle(&mut ws, &mut viewer);
    assert!(painted_rects(&open).any(|rect| rect.fill == colors.bg));
    assert!(
        !painted_rects(&open)
            .any(|rect| rect.fill == colors.item_selected_bg || rect.fill == colors.item_hover_bg)
    );
    let next = h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::ArrowDown, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    let row = painted_rects(&next)
        .find(|rect| rect.fill == colors.item_hover_bg)
        .unwrap();
    assert_eq!(row.corner_radius, egui::CornerRadius::same(7));
}

#[test]
fn pressed_scroll_button_has_distinct_immediate_feedback() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    let at = rect_center(strip(&ws).scroll_forward.unwrap());
    let fill = |out: &FullOutput| {
        painted_rects(out)
            .find(|rect| rect.rect.center().distance(at) < 0.1)
            .unwrap()
            .fill
    };
    let hovered = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(at)],
        Modifiers::NONE,
        0.016,
    );
    let down = h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(at, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.001,
    );
    assert_ne!(fill(&hovered), fill(&down));
}

#[test]
fn context_menu_keyboard_scroll_reveals_the_last_action_without_animation() {
    let (mut ws, mut viewer, mut h) = tabs(LayoutDirection::Ltr);
    h.screen.max.y = 150.0;
    h.ctx.all_styles_mut(|style| style.animation_time = 5.0);
    let mut style = EguiDockStyle::default();
    let popup = Color32::from_rgb(31, 42, 53);
    style.theme.popups.item_ink = popup;
    ws.set_style(style);
    h.step_idle(&mut ws, &mut viewer);
    let at = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, A.into());
    h.right_click(&mut ws, &mut viewer, at);
    let open = h.step_idle(&mut ws, &mut viewer);
    assert!(open.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "Split Right" && t.fallback_color == popup && t.opacity_factor >= 1.0)));
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::ArrowUp, Modifiers::NONE)],
        Modifiers::NONE,
        0.001,
    );
    let next = h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.001);
    assert!(next.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "Close All Tabs" && s.clip_rect.contains(t.pos + 0.5 * t.galley.size()))));
}
