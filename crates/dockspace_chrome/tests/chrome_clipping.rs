//! Regression tests for clipped tab labels and popup row viewports.

use dockspace::{ItemId, LayoutDirection, LogicalRect, TabKey, TabMemberInfo};
use dockspace_chrome::{
    HeaderActionId, HeaderActionSlot, SolvedPopupMenu, SolvedTabStrip, TabStripConfig,
    TabStripDropHit, TabStripHit, effective_close_inset,
};

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn member(item: ItemId) -> TabMemberInfo {
    TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        visible: true,
        selected: false,
        pinned: false,
        layout_title: None,
    }
}

fn assert_scrolled_label_clipping(direction: LayoutDirection) {
    let header = rect(-40.0, 16.0, 16.0, 24.0);
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    let config = TabStripConfig {
        overflow_button_extent: 0.0,
        ..TabStripConfig::default()
    };
    let solve = |scroll| {
        SolvedTabStrip::solve(
            header,
            &members,
            scroll,
            direction,
            config,
            |_| true,
            |_| 42.0,
        )
    };

    let partially_clipped = solve(40.0);
    let tab = &partially_clipped.tabs[0];
    assert_eq!(
        Some(tab.text_bounds()),
        tab.text_layout_bounds().intersect(tab.visible_bounds)
    );

    // Only the first tab's trailing edge and the second tab's leading padding are visible.
    let fully_clipped = solve(72.0);
    assert_eq!(fully_clipped.tabs.len(), 2);
    let expected = match direction {
        LayoutDirection::Ltr => [(-102.0, -40.0), (-20.0, -24.0)],
        LayoutDirection::Rtl => [(-4.0, -24.0), (-86.0, -40.0)],
    };
    for (tab, (layout_x, clip_x)) in fully_clipped.tabs.iter().zip(expected) {
        assert_eq!(tab.text_layout_bounds(), rect(layout_x, 16.0, 42.0, 24.0));
        assert_eq!(tab.text_bounds(), rect(clip_x, 16.0, 0.0, 24.0));
    }
}

#[test]
fn ltr_tab_labels_have_empty_bounds_when_fully_clipped() {
    assert_scrolled_label_clipping(LayoutDirection::Ltr);
}

#[test]
fn rtl_tab_labels_have_empty_bounds_when_fully_clipped() {
    assert_scrolled_label_clipping(LayoutDirection::Rtl);
}

#[test]
fn fractional_header_splits_are_disjoint_and_mirror_each_button_by_id() {
    use HeaderActionId::{Float, PaneMenu, Pin, Zoom};
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    let leading = [
        HeaderActionSlot::new(Pin, 2.1, 1),
        HeaderActionSlot::new(Float, 3.2, 1),
    ];
    let trailing = [
        HeaderActionSlot::new(Zoom, 3.4, 1),
        HeaderActionSlot::new(PaneMenu, 4.5, 1),
    ];
    for (origin, width, spacing) in [(5.1, 64.1, 0.0), (5.1, 64.1, 0.3), (-24.0, 128.0, 1.0)] {
        let header = rect(origin, 8.1, width, 24.2);
        let solve = |direction| {
            SolvedTabStrip::solve_with_actions(
                header,
                &members,
                0.0,
                direction,
                TabStripConfig {
                    spacing,
                    action_spacing: spacing,
                    overflow_button_extent: 4.1,
                    ..TabStripConfig::default()
                },
                &leading,
                &trailing,
                |_| true,
                |_| 100.0,
            )
        };
        let ltr = solve(LayoutDirection::Ltr);
        let rtl = solve(LayoutDirection::Rtl);
        let regions = |strip: &SolvedTabStrip| {
            [
                (
                    strip.action_bounds(Pin).unwrap(),
                    Some(TabStripHit::Action(Pin)),
                ),
                (
                    strip.action_bounds(Float).unwrap(),
                    Some(TabStripHit::Action(Float)),
                ),
                (strip.viewport, None),
                (
                    strip.scroll_backward.unwrap(),
                    Some(TabStripHit::ScrollBackward),
                ),
                (
                    strip.scroll_forward.unwrap(),
                    Some(TabStripHit::ScrollForward),
                ),
                (
                    strip.overflow_menu.unwrap(),
                    Some(TabStripHit::OverflowMenu),
                ),
                (
                    strip.action_bounds(Zoom).unwrap(),
                    Some(TabStripHit::Action(Zoom)),
                ),
                (
                    strip.action_bounds(PaneMenu).unwrap(),
                    Some(TabStripHit::Action(PaneMenu)),
                ),
            ]
        };
        for strip in [&ltr, &rtl] {
            let parts = regions(strip);
            for (index, (part, hit)) in parts.iter().enumerate() {
                assert_eq!(*part, part.clamp_to(header));
                for (other, _) in &parts[..index] {
                    assert_eq!(part.intersect(*other), None, "{part:?} vs {other:?}");
                }
                if let Some(hit) = hit {
                    assert_eq!(strip.hit_test(part.center()), Some(*hit));
                    assert_eq!(strip.drop_hit_at(part.center()), TabStripDropHit::Blocked);
                }
            }
            for pair in parts.windows(2) {
                let (left, right) = match strip.direction {
                    LayoutDirection::Ltr => (pair[0].0, pair[1].0),
                    LayoutDirection::Rtl => (pair[1].0, pair[0].0),
                };
                assert!(left.max().x() <= right.x());
                if spacing == 0.0 {
                    assert_eq!(left.max().x().to_bits(), right.x().to_bits());
                }
            }
        }
        assert_eq!(
            rtl.action_bounds(PaneMenu).unwrap().x().to_bits(),
            header.x().to_bits()
        );
        assert_eq!(
            rtl.action_bounds(Pin).unwrap().max().x().to_bits(),
            header.max().x().to_bits()
        );
        for ((normal, _), (mirror, _)) in regions(&ltr).into_iter().zip(regions(&rtl)) {
            let axis = 2.0 * header.center().x();
            assert!((normal.x() + mirror.max().x() - axis).abs() < 1e-12);
            assert!((normal.max().x() + mirror.x() - axis).abs() < 1e-12);
        }
    }
}

#[test]
fn overflow_threshold_uses_net_width_and_mirrors_exactly_on_binary_fractions() {
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    let solve = |direction, width| {
        SolvedTabStrip::solve_with_actions(
            rect(5.125, 8.0, width, 24.0),
            &members,
            0.0,
            direction,
            TabStripConfig::default(),
            &[HeaderActionSlot::new(HeaderActionId::Pin, 12.25, 1)],
            &[HeaderActionSlot::new(HeaderActionId::PaneMenu, 18.25, 1)],
            |_| false,
            |_| 10.0,
        )
    };
    let threshold = 72.0 * 2.0 + 2.0 + 12.25 + 18.25 - 0.5;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let strip = solve(direction, threshold);
        assert_eq!(strip.overflow_menu, None);
        let gap_x = match direction {
            LayoutDirection::Ltr => strip.viewport.x() + 73.0,
            LayoutDirection::Rtl => strip.viewport.max().x() - 73.0,
        };
        assert_eq!(
            strip.drop_hit_at(dockspace::LogicalPoint::new(gap_x, 16.0).unwrap()),
            TabStripDropHit::Gap {
                index: 1,
                hovered: None
            }
        );
    }
    let ltr = solve(LayoutDirection::Ltr, threshold - 0.125);
    let rtl = solve(LayoutDirection::Rtl, threshold - 0.125);
    let axis = 2.0 * ltr.header_bounds.center().x();
    for (normal, mirrored) in [
        (ltr.leading_actions[0].bounds, rtl.leading_actions[0].bounds),
        (ltr.viewport, rtl.viewport),
        (ltr.scroll_backward.unwrap(), rtl.scroll_backward.unwrap()),
        (ltr.scroll_forward.unwrap(), rtl.scroll_forward.unwrap()),
        (ltr.overflow_menu.unwrap(), rtl.overflow_menu.unwrap()),
        (
            ltr.trailing_actions[0].bounds,
            rtl.trailing_actions[0].bounds,
        ),
    ] {
        assert_eq!((axis - normal.max().x()).to_bits(), mirrored.x().to_bits());
        assert_eq!((axis - normal.x()).to_bits(), mirrored.max().x().to_bits());
    }
}

#[test]
fn compact_label_ends_at_or_before_the_reserved_slot_in_both_directions() {
    let members = [member(ItemId::const_new::<1>())];
    for (padding, inset) in [(0.0, 2.0), (4.0, 2.0), (10.0, 2.5), (20.0, 4.0)] {
        assert!((effective_close_inset(padding) - inset).abs() < f64::EPSILON);
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for closable in [true, false] {
                let strip = SolvedTabStrip::solve(
                    rect(5.1, 4.0, 64.1, 24.0),
                    &members,
                    0.0,
                    direction,
                    TabStripConfig {
                        tab_horizontal_padding: padding,
                        ..TabStripConfig::default()
                    },
                    |_| closable,
                    |_| 100.0,
                );
                let tab = &strip.tabs[0];
                let slot = tab.trailing_slot_bounds().unwrap();
                assert_eq!(tab.close_bounds(), closable.then_some(slot));
                assert!(tab.text_layout_bounds().width() > 0.0);
                assert_eq!(tab.text_layout_bounds().intersect(slot), None);
                let actual = match direction {
                    LayoutDirection::Ltr => tab.full_bounds.max().x() - slot.max().x(),
                    LayoutDirection::Rtl => slot.x() - tab.full_bounds.x(),
                };
                assert!((actual - inset).abs() < 1e-12);
            }
        }
    }
}

#[test]
fn wide_cjk_label_never_uses_the_visible_close_slot_as_text() {
    let header = rect(0.0, 0.0, 20.0, 24.0);
    let mut members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    members[0].layout_title = Some("工作区布局中的长标题".into());
    let config = TabStripConfig {
        overflow_button_extent: 0.0,
        ..TabStripConfig::default()
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let solve = |scroll| {
            SolvedTabStrip::solve(
                header,
                &members,
                scroll,
                direction,
                config,
                |_| true,
                |member| {
                    member
                        .layout_title
                        .as_ref()
                        .map_or(42.0, |label| (label.chars().count() as f64) * 16.0)
                },
            )
        };
        let width = solve(0.0).tabs[0].full_bounds.width();
        let clipped = solve(width - 6.0);
        let tab = &clipped.tabs[0];
        assert_eq!(tab.text_bounds().width().to_bits(), 0.0_f64.to_bits());
        let slot = tab.trailing_slot().unwrap();
        let paint = slot.visible_bounds.unwrap();
        assert_eq!(paint.width().to_bits(), 2.0_f64.to_bits());
        assert!(!slot.center_visible() && !slot.is_center_visible_in(header));
        assert_eq!(tab.close_bounds(), None);
        assert_eq!(
            clipped.hit_test(paint.center()),
            Some(TabStripHit::TabBody(tab.key))
        );

        let exposed = solve(width - 15.0);
        let tab = &exposed.tabs[0];
        let slot = tab.close_slot().unwrap();
        assert!(slot.center_visible() && slot.is_center_visible_in(header));
        assert!(!slot.is_center_visible_in(rect(0.0, 0.0, 20.0, 12.0)));
        assert_eq!(tab.close_bounds(), slot.visible_bounds);
        assert_eq!(
            exposed.hit_test(slot.center()),
            Some(TabStripHit::TabClose(tab.key))
        );
    }
}

#[test]
fn narrow_tab_keeps_an_empty_clip_when_no_label_space_fits() {
    let header = rect(-40.0, 16.0, 8.0, 24.0);
    let members = [member(ItemId::const_new::<1>())];
    let default = TabStripConfig::default();
    let oversized = TabStripConfig {
        tab_horizontal_padding: f64::MAX,
        close_button_extent: f64::MAX,
        ..default
    };
    for (direction, x) in [(LayoutDirection::Ltr, -32.0), (LayoutDirection::Rtl, -40.0)] {
        for config in [default, oversized] {
            let strip =
                SolvedTabStrip::solve(header, &members, 0.0, direction, config, |_| true, |_| 42.0);
            let tab = &strip.tabs[0];
            assert_eq!(tab.visible_bounds, header);
            let empty = rect(x, 16.0, 0.0, 24.0);
            assert_eq!(tab.text_bounds(), empty);
            assert_eq!(tab.text_layout_bounds(), empty);
        }
    }
}

#[test]
fn popup_scrolls_below_anchor_inside_offset_plane_without_covering_the_topbar() {
    let plane = rect(48.0, 64.0, 800.0, 300.0);
    let anchor = rect(360.0, 100.0, 30.0, 30.0);
    let members: Vec<_> = (1..=10)
        .map(|id| member(ItemId::try_from(id).unwrap()))
        .collect();
    for (direction, left) in [(LayoutDirection::Ltr, 190.0), (LayoutDirection::Rtl, 360.0)] {
        let solve = |scroll| {
            SolvedPopupMenu::solve_in_direction(
                anchor, plane, &members, 26.0, 200.0, 300.0, 4.0, scroll, direction,
            )
        };
        let popup = solve(0.0);
        assert_eq!(popup.bounds, rect(left, 130.0, 200.0, 234.0));
        assert_eq!(popup.viewport, rect(left + 4.0, 134.0, 192.0, 226.0));
        assert!((popup.max_scroll_offset - 34.0).abs() < f64::EPSILON);
        assert_eq!(popup.bounds.intersect(anchor), None);
        assert_eq!(popup.rows[9].visible_bounds, None);
        let last = solve(1_000.0);
        assert_eq!(
            last.rows[9].visible_bounds,
            Some(rect(left + 4.0, 334.0, 192.0, 26.0))
        );
    }
}

#[test]
fn popup_fit_tolerance_preserves_below_preference_without_crossing_the_plane() {
    let plane = rect(48.0, 64.0, 800.0, 300.0);
    let members = [member(ItemId::const_new::<1>())];
    for (shortfall, below) in [(0.0, true), (0.5e-6, true), (2e-6, false)] {
        let anchor = rect(320.0, 300.0 + shortfall, 24.0, 30.0);
        let popup = SolvedPopupMenu::solve(anchor, plane, &members, 26.0, 120.0, 100.0, 4.0, 0.0);
        assert_eq!(popup.bounds, popup.bounds.clamp_to(plane));
        assert_eq!(popup.bounds.intersect(anchor), None);
        if below {
            assert_eq!(popup.bounds.y().to_bits(), anchor.max().y().to_bits());
            assert_eq!(popup.bounds.max().y().to_bits(), plane.max().y().to_bits());
        } else {
            assert_eq!(popup.bounds.max().y().to_bits(), anchor.y().to_bits());
        }
    }
}

#[test]
fn popup_uses_available_side_and_only_overlaps_when_neither_side_fits_a_row() {
    let plane = rect(48.0, 64.0, 800.0, 300.0);
    let members: Vec<_> = (1..=10)
        .map(|id| member(ItemId::try_from(id).unwrap()))
        .collect();
    for (anchor_y, anchor_h, expected_y, expected_h) in [
        (-100.0, 30.0, 64.0, 268.0),
        (500.0, 30.0, 96.0, 268.0),
        (50.0, 30.0, 80.0, 268.0),
        (350.0, 30.0, 82.0, 268.0),
        (199.0, 30.0, 229.0, 135.0),
        (250.0, 30.0, 64.0, 186.0),
        (90.0, 260.0, 64.0, 26.0),
        (80.0, 260.0, 64.0, 268.0),
    ] {
        let anchor = rect(48.0, anchor_y, 24.0, anchor_h);
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let popup = SolvedPopupMenu::solve_in_direction(
                anchor, plane, &members, 26.0, 200.0, 300.0, 4.0, 0.0, direction,
            );
            assert_eq!(popup.bounds, rect(48.0, expected_y, 200.0, expected_h));
            assert_eq!(popup.bounds, popup.bounds.clamp_to(plane));
            if anchor_y - plane.y() >= 26.0 || plane.max().y() - anchor.max().y() >= 26.0 {
                assert_eq!(popup.bounds.intersect(anchor), None);
            }
        }
    }
}

#[test]
fn tight_popup_width_preserves_visible_rows_and_vertical_padding() {
    let anchor = rect(-52.0, 16.0, 24.0, 16.0);
    let plane = rect(-48.0, 16.0, 8.0, 120.0);
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    let popup = SolvedPopupMenu::solve(anchor, plane, &members, 24.0, 120.0, 96.0, 6.0, 0.0);

    assert_eq!(popup.bounds, rect(-48.0, 32.0, 8.0, 60.0));
    assert_eq!(popup.viewport, rect(-44.5, 38.0, 1.0, 48.0));
    assert_eq!(
        popup.rows[0].visible_bounds,
        Some(rect(-44.5, 38.0, 1.0, 24.0))
    );
    assert_eq!(
        popup.rows[1].visible_bounds,
        Some(rect(-44.5, 62.0, 1.0, 24.0))
    );
}

#[test]
fn tight_popup_height_preserves_row_scrolling_and_horizontal_padding() {
    let anchor = rect(-48.0, 0.0, 24.0, 16.0);
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    for (height, viewport) in [
        (8.0, rect(-42.0, 16.0, 68.0, 8.0)),
        (28.0, rect(-42.0, 18.0, 68.0, 24.0)),
    ] {
        let plane = rect(-48.0, 16.0, 80.0, height);
        let popup = SolvedPopupMenu::solve_in_direction(
            anchor,
            plane,
            &members,
            24.0,
            120.0,
            96.0,
            6.0,
            100.0,
            LayoutDirection::Rtl,
        );

        assert_eq!(popup.bounds, plane);
        assert_eq!(popup.viewport, viewport);
        assert!((popup.max_scroll_offset - (48.0 - viewport.height())).abs() < f64::EPSILON);
        assert!((popup.scroll_offset - popup.max_scroll_offset).abs() < f64::EPSILON);
        assert_eq!(popup.rows[0].visible_bounds, None);
        assert_eq!(popup.rows[1].visible_bounds, Some(viewport));
    }
}

#[test]
fn popup_keeps_a_hit_target_when_both_padding_axes_are_constrained() {
    let members = [
        member(ItemId::const_new::<1>()),
        member(ItemId::const_new::<2>()),
    ];
    let anchor = rect(0.0, 0.0, 24.0, 24.0);
    let plane = rect(0.0, 0.0, 0.75, 6.0);
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let popup = SolvedPopupMenu::solve_in_direction(
            anchor, plane, &members, 24.0, 120.0, 96.0, 6.0, 0.0, direction,
        );
        assert_eq!(popup.bounds, plane);
        assert_eq!(popup.viewport, plane);
        assert_eq!(popup.rows[0].visible_bounds, Some(plane));
        assert_eq!(popup.rows[1].visible_bounds, None);
    }
}
