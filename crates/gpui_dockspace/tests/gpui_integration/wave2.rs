use super::*;
use dockspace::TabMemberInfo;
use dockspace_chrome::{TabMeasurement, TabStripHit, TabStripRequest};

#[test]
fn compact_dirty_slot_is_passive_and_independent_of_status_and_icon() {
    let members = [TabMemberInfo::new(A.into()), TabMemberInfo::new(B.into())];
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let strip = TabStripRequest::new(rect(0.0, 0.0, 500.0, 32.0), &members)
            .config(TabStripConfig {
                reserve_close_slot: false,
                tab_horizontal_padding: 2.0,
                ..Default::default()
            })
            .direction(direction)
            .solve(|member| {
                TabMeasurement::new(60.0)
                    .with_leading(16.0)
                    .with_status(8.0)
                    .with_closable(member.key == B.into())
                    .with_reserve_trailing_slot(member.key == A.into())
            });
        let dirty = &strip.tabs[0];
        assert!(!dirty.closable && dirty.close_slot().is_none());
        let slot = dirty.trailing_slot().unwrap();
        assert!(slot.is_visible());
        assert_eq!(
            strip.hit_test(slot.center()),
            Some(TabStripHit::TabBody(A.into()))
        );
        let clean = &strip.tabs[1];
        let close = clean.close_slot().unwrap();
        assert_eq!(
            strip.hit_test(close.center()),
            Some(TabStripHit::TabClose(B.into()))
        );
        let icon = clean.leading_slot().unwrap();
        let status = clean.status_slot().unwrap();
        assert_eq!(icon.layout_bounds.width(), 16.0);
        assert_eq!(status.layout_bounds.width(), 8.0);
        let slots = [icon, clean.label_slot(), status, close];
        for pair in slots.windows(2) {
            assert!(
                pair[0]
                    .layout_bounds
                    .intersect(pair[1].layout_bounds)
                    .is_none()
            );
            assert_eq!(
                pair[0].center().x() < pair[1].center().x(),
                direction == LayoutDirection::Ltr
            );
        }
    }
}

#[gpui::test]
fn controls_only_header_defers_selection_reveal_until_widened(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut work = Fixture::new(
            cx,
            DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F])),
            DockPolicy::default(),
        );
        let probe = ChromeProbe::default();
        work.update(|ws, _, cx| {
            ws.set_direction(direction, cx);
            ws.set_skin(probe.clone(), cx);
            ws.customize_style(
                |style| {
                    style.metrics.tab_strip.min_tab_width = 120.0;
                    style.metrics.tab_strip.max_tab_width = 120.0;
                },
                cx,
            );
        });
        let node = work.tabs(A);
        work.update(|ws, _, cx| {
            ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Node(node)))
                .unwrap();
        });
        work.ui.simulate_resize(size(px(22.0), px(300.0)));
        work.frame();
        assert!(work.layout().zoomed.is_some());
        work.update(|ws, _, cx| ws.select_tab(node, F.into(), cx).unwrap());
        work.frame();
        assert!(work.active(F));
        assert!(
            work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_none()
                && ws.tab_bounds(MAIN_SURFACE, F.into()).is_none())
        );
        probe.take();
        work.ui.update(|window, cx| window.draw(cx).clear(cx));
        let controls = probe
            .take()
            .into_iter()
            .filter_map(|event| match event {
                ChromePaint::Control(icon, _) => Some(icon),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(controls, [DockIcon::ChevronsUpDown]);
        work.ui.simulate_resize(size(px(360.0), px(300.0)));
        work.frame();

        assert_eq!(work.tab(F).size.width, px(120.0));
        assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_none()));
    }
}

#[gpui::test]
fn tab_list_scrolls_above_trigger_and_reveals_active_row_on_open(cx: &mut TestAppContext) {
    let split = DockNode::equal_split(
        Axis::Vertical,
        [DockNode::pane(A), DockNode::tabs([B, C, D, E, F])],
    )
    .unwrap();
    let mut work = Fixture::new(cx, DockLayout::single(split), DockPolicy::default());
    let probe = ChromeProbe::default();
    let node = work.tabs(B);
    let marker = gpui::Hsla::from(gpui::rgb(0x21_fe_45));
    work.update(|ws, _, cx| {
        ws.select_tab(node, F.into(), cx).unwrap();
        ws.set_skin(probe.clone(), cx);
        ws.customize_style(|style| style.theme.popups.bg = marker, cx);
    });
    work.ui.simulate_resize(size(px(340.0), px(220.0)));
    work.frame();
    let trigger = probe.control(DockIcon::ChevronsUpDown);
    work.click(trigger);
    let row = work
        .ui
        .debug_bounds("dock-selected-tab-row")
        .expect("selected last row is visible on open");
    work.ui.update(|window, _| {
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        let popup = quads
            .iter()
            .find(|q| q.background == marker.into())
            .expect("popup background");
        assert!(popup.bounds.bottom() < trigger.y.scale(scale));
        assert!(popup.bounds.size.height < px(150.0).scale(scale));
        assert!(row.bottom().scale(scale) <= popup.bounds.bottom());
        assert!(row.top().scale(scale) >= popup.bounds.top());
    });
    work.ui.simulate_keystrokes("down enter");
    work.frame();
    assert!(work.active(B));
}

#[gpui::test]
fn floating_preview_badge_tracks_logical_trailing_edge(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let split = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([A, B]), DockNode::pane(C)],
        )
        .unwrap();
        let mut work = Fixture::new(cx, DockLayout::single(split), DockPolicy::default());
        let marker = gpui::Hsla::from(gpui::rgb(0x21_fe_45));
        work.update(|ws, _, cx| {
            ws.set_direction(direction, cx);
            ws.set_docking_with_shift(true, cx);
            ws.customize_style(
                |style| style.theme.overlays.floating_preview_badge_bg = marker,
                cx,
            );
        });
        work.frame();
        let to = point(px(500.0), px(120.0));
        let from = work.tab(B).center();
        work.press(from);
        work.drag_to(to, Modifiers::none());
        let preview = work.layout().overlay.unwrap().floating_preview.unwrap();
        work.ui.update(|window, cx| {
            let quads = window.painted_quads();
            let style = work.ws.read(cx).style();
            assert!(quads.iter().any(|quad| {
                quad.background == style.theme.overlays.floating_preview_title_bg.into()
                    && quad.corner_radii.top_left
                        == px(style.metrics.floating_radius - 1.0).scale(window.scale_factor())
            }));
            let badge = quads
                .iter()
                .find(|q| q.background == marker.into())
                .unwrap();
            assert_eq!(
                badge.bounds.center().x > center(preview).x.scale(window.scale_factor()),
                direction == LayoutDirection::Ltr
            );
        });
        work.ui.simulate_keystrokes("escape");
    }
}

#[gpui::test]
fn collapsed_expand_obeys_toggle_policy_independently_of_collapse(cx: &mut TestAppContext) {
    for (allow, collapsible) in [(true, false), (true, true), (false, true), (false, false)] {
        let dock = EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(RootId::const_new::<9>(), DockNode::tabs([C])),
            200.0,
        )
        .with_open(false)
        .with_collapsible(collapsible)
        .with_collapsed_strip(28.0);
        let layout =
            DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_edge_dock(dock)])
                .unwrap();
        let policy = DockPolicy {
            allow_edge_dock_toggle: allow,
            ..DockPolicy::default()
        };
        let mut work = Fixture::new(cx, layout, policy);
        work.panel(C, "Bottom rail");
        let strip_color = gpui::Hsla::from(gpui::rgb(0x21_fe_45));
        let mode_color = gpui::Hsla::from(gpui::rgb(0xfe_21_45));
        work.update(|ws, _, cx| {
            ws.customize_style(
                |style| {
                    style.theme.drawers.strip_bg = strip_color;
                    style.theme.drawers.mode_pill_bg = mode_color;
                },
                cx,
            );
        });
        work.frame();
        let collapsed = work.layout().edge_docks.remove(0);
        assert_eq!(collapsed.can_toggle(), allow);
        work.ui.update(|window, _| {
            let quads = window.painted_quads();
            let rail_end = quads
                .iter()
                .filter(|q| q.background == strip_color.into())
                .map(|q| q.bounds.right())
                .max()
                .unwrap();
            let mode_start = quads
                .iter()
                .filter(|q| q.background == mode_color.into())
                .map(|q| q.bounds.left())
                .min()
                .unwrap();
            assert!(rail_end < mode_start);
        });
        work.click(center(collapsed.collapsed_strip_bounds.unwrap()));
        assert_eq!(work.layout().edge_docks[0].open, allow);
    }
}
