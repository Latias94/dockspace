use super::*;

fn overflowing_tabs(cx: &mut TestAppContext, direction: LayoutDirection) -> Fixture {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.update(|ws, _, cx| {
        ws.set_direction(direction, cx);
        ws.customize_style(
            |style| {
                let config = &mut style.metrics.tab_strip;
                config.min_tab_width = 120.0;
                config.max_tab_width = 120.0;
                config.tab_horizontal_padding = 20.0;
            },
            cx,
        );
    });
    work.ui.simulate_resize(size(px(400.0), px(300.0)));
    work.frame();
    work
}

fn scroll_forward(work: &mut Fixture, position: Point<Pixels>, distance: Pixels) {
    work.ui.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), -distance)),
        ..Default::default()
    });
    work.frame();
}

#[gpui::test]
fn clipped_close_sliver_clicks_the_tab_body_in_both_directions(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut work = overflowing_tabs(cx, direction);
        let tab = work.tab(A);
        // Four points of trailing inset and three points of the close slot remain.
        scroll_forward(&mut work, tab.center(), tab.size.width - px(7.0));
        let sliver = work.tab(A);
        assert_eq!(sliver.size.width, px(7.0));
        let x = match direction {
            LayoutDirection::Ltr => sliver.left() + px(1.0),
            LayoutDirection::Rtl => sliver.right() - px(1.0),
        };
        work.click(point(x, sliver.center().y));
        assert!(work.active(A));
        assert_eq!(work.tab(A), tab);
    }
}

#[gpui::test]
fn selecting_the_active_tab_again_reveals_it_after_manual_scroll(cx: &mut TestAppContext) {
    let mut work = overflowing_tabs(cx, LayoutDirection::Ltr);
    let node = work.tabs(A);
    let tab = work.tab(A);
    scroll_forward(&mut work, tab.center(), px(500.0));
    assert!(work.active(A));
    assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_none()));
    assert!(!work.update(|ws, _, cx| ws.select_tab(node, A.into(), cx).unwrap()));
    work.frame();
    assert_eq!(work.tab(A), tab);
}

#[gpui::test]
fn drag_scroll_uses_the_visible_left_edge_of_a_clipped_float(cx: &mut TestAppContext) {
    let floating = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C, D, E, F])),
        rect(-90.0, 170.0, 400.0, 240.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(floating)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.update(|ws, _, cx| {
        ws.customize_style(|style| style.metrics.tab_strip.min_tab_width = 180.0, cx);
    });
    work.frame();
    let first = work.tab(C);
    assert_eq!(first.left(), px(0.0));
    assert!(first.size.width < px(150.0));
    scroll_forward(&mut work, first.center(), px(36.0));
    let scrolled = work.tab(C);
    assert!(scrolled.size.width < first.size.width);
    let source = work.tab(A).center();
    work.press(source);
    work.drag_to(point(px(1.0), scrolled.center().y), Modifiers::none());
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(16));
        work.frame();
    }
    assert!(work.tab(C).size.width > scrolled.size.width);
    work.ui.simulate_keystrokes("escape");
}

fn dirty_center(work: &mut Fixture) -> Point<Pixels> {
    let color = work.read(|ws| ws.theme().tabs.dirty_dot);
    work.ui.update(|window, _| {
        let scale = window.scale_factor();
        let dot = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                quad.background == color.into() && quad.bounds.size.width == px(4.0).scale(scale)
            })
            .expect("dirty dot painted");
        let center = dot.bounds.center();
        assert!(dot.content_mask.bounds.contains(&center));
        point(px(center.x.as_f32() / scale), px(center.y.as_f32() / scale))
    })
}

#[gpui::test]
fn dirty_status_keeps_its_gap_and_survives_hover_without_close_buttons(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, panel) = work.panel(A, "Draft");
    panel.dirty.set(true);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        ws.set_skin(probe.clone(), cx);
        ws.customize_style(
            |style| {
                let config = &mut style.metrics.tab_strip;
                config.min_tab_width = 1.0;
                config.close_button_extent = 0.0;
                config.status_slot_spacing = 3.0;
            },
            cx,
        );
    });
    work.frame();
    let tab = work.tab(A);
    work.ui
        .simulate_mouse_move(tab.center(), None, Modifiers::none());
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| style.metrics.tab_strip.status_slot_spacing = 10.0,
            cx,
        );
    });
    work.frame();
    assert_eq!(work.tab(A).size.width, tab.size.width + px(7.0));
    let dot = dirty_center(&mut work);
    assert!(work.tab(A).contains(&dot));
    assert!(
        probe
            .take()
            .contains(&ChromePaint::SelectedTabSlot(px(18.0)))
    );
    work.click(dot);
    assert!(work.active(A));
}

fn narrow_title(
    cx: &mut TestAppContext,
    width: f64,
    direction: LayoutDirection,
    dirty: bool,
) -> (Fixture, ChromeProbe) {
    let floating = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::pane(C)),
        rect(100.0, 170.0, width + 2.0, 200.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(floating)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, palette) = work.panel(C, "Palette");
    palette.dirty.set(dirty);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        ws.set_direction(direction, cx);
        ws.set_skin(probe.clone(), cx);
    });
    work.frame();
    assert_eq!(
        work.layout().contained[0]
            .visible_title_bounds()
            .unwrap()
            .width(),
        width
    );
    (work, probe)
}

#[gpui::test]
fn compact_title_menu_and_grip_are_independently_reachable(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [36.0, 44.0, 45.0, 46.0] {
            let (mut work, probe) = narrow_title(cx, width, direction, false);
            let paints = probe.take();
            let grip = paints
                .iter()
                .find_map(|paint| match paint {
                    ChromePaint::Grip(bounds) => Some(*bounds),
                    _ => None,
                })
                .unwrap();
            let menu = paints.iter().find_map(|paint| match paint {
                ChromePaint::Control(DockIcon::Ellipsis, at) if at.y > px(170.0) => Some(*at),
                _ => None,
            });
            if width >= 44.0 {
                work.click(menu.expect("compact menu button"));
                let popup = work.read(|ws| ws.theme().popups.bg);
                work.ui.update(|window, _| {
                    assert!(
                        window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.background == popup.into())
                    );
                });
                work.ui.simulate_keystrokes("escape");
                work.frame();
            } else {
                assert!(menu.is_none());
            }
            work.ui
                .simulate_mouse_down(grip.center(), MouseButton::Right, Modifiers::none());
            work.ui
                .simulate_mouse_up(grip.center(), MouseButton::Right, Modifiers::none());
            work.frame();
            work.ui.simulate_keystrokes("up enter");
            work.frame();
            assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
        }
    }
}

#[gpui::test]
fn narrow_dirty_titles_keep_the_indicator_in_both_directions(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [112.0, 116.0, 124.0, 134.0] {
            let (mut work, probe) = narrow_title(cx, width, direction, true);
            let dot = dirty_center(&mut work);
            let title = work.layout().contained[0].visible_title_bounds().unwrap();
            assert!(title.contains(LogicalPoint::new(f64::from(dot.x), f64::from(dot.y)).unwrap()));
            let menu = probe.control(DockIcon::Ellipsis);
            assert_eq!(dot.x < menu.x, direction == LayoutDirection::Ltr);
        }
    }
}

#[gpui::test]
fn narrow_tab_list_click_selects_a_closable_row(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [22.0, 36.0] {
            let mut work = overflowing_tabs(cx, direction);
            let probe = ChromeProbe::default();
            work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
            work.ui.simulate_resize(size(px(width), px(300.0)));
            work.frame();
            work.click(probe.control(DockIcon::ChevronsUpDown));
            let row = work.ui.debug_bounds("dock-selected-tab-row").unwrap();
            let second = point(px(width * 0.5), row.center().y + row.size.height);
            work.click(second);
            assert!(work.active(B), "{width}pt {direction:?}");
        }
    }
}

#[gpui::test]
fn tab_list_close_cannot_move_to_a_different_row_during_press(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut work = overflowing_tabs(cx, direction);
        let probe = ChromeProbe::default();
        work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
        work.frame();
        let node = work.tabs(A);
        work.click(probe.control(DockIcon::ChevronsUpDown));
        let close = probe.control(DockIcon::Close);
        work.ui
            .simulate_mouse_down(close, MouseButton::Left, Modifiers::none());
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| core.reorder_tab(node, F.into(), 4))
                .unwrap()
        });
        work.frame();
        work.ui
            .simulate_mouse_up(close, MouseButton::Left, Modifiers::none());
        work.frame();
        assert_eq!(work.order(node), [A, B, C, D, F, E]);
        work.click(close);
        assert_eq!(work.order(node), [A, B, C, D, F]);
    }
}

#[gpui::test]
fn dirty_slot_swaps_immediately_and_pressed_chrome_is_tinted(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, panel) = work.panel(A, "Draft");
    panel.dirty.set(true);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let at = dirty_center(&mut work);
    probe.take();
    work.ui.simulate_mouse_move(at, None, Modifiers::none());
    work.frame();
    let close = probe.control(DockIcon::Close);
    assert!(work.tab(A).contains(&close));
    work.ui.update(|window, cx| {
        let color = work.ws.read(cx).theme().tabs.dirty_dot;
        assert!(
            !window
                .painted_quads()
                .iter()
                .any(|q| q.background == color.into())
        );
    });
    work.press(close);
    work.frame();
    work.ui.update(|window, cx| {
        let tint = work.ws.read(cx).theme().surfaces.focus_ring.opacity(0.28);
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|q| q.background == tint.into()
                    && q.bounds.contains(&close.scale(window.scale_factor())))
        );
    });
    work.release(close, Modifiers::none());
    assert!(!work.read(|ws| ws.dockspace().is_item_open(A)));
}
