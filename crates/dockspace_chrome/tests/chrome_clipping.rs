//! Regression tests for clipped tab labels and popup row viewports.

use dockspace::{ItemId, LayoutDirection, LogicalRect, TabKey, TabMemberInfo};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripConfig};

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn member(item: ItemId) -> TabMemberInfo {
    TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        visible: true,
        selected: false,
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
        Some(tab.text_bounds),
        tab.text_layout_bounds.intersect(tab.visible_bounds)
    );

    // Only the first tab's trailing edge and the second tab's leading padding are visible.
    let fully_clipped = solve(72.0);
    assert_eq!(fully_clipped.tabs.len(), 2);
    let expected = match direction {
        LayoutDirection::Ltr => [(-102.0, -40.0), (-20.0, -24.0)],
        LayoutDirection::Rtl => [(-4.0, -24.0), (-86.0, -40.0)],
    };
    for (tab, (layout_x, clip_x)) in fully_clipped.tabs.iter().zip(expected) {
        assert_eq!(tab.text_layout_bounds, rect(layout_x, 16.0, 42.0, 24.0));
        assert_eq!(tab.text_bounds, rect(clip_x, 16.0, 0.0, 24.0));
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
        let clipped = solve(width - 10.0);
        let tab = &clipped.tabs[0];
        assert_eq!(tab.text_bounds.width().to_bits(), 0.0_f64.to_bits());
        assert!(tab.close_bounds.is_some());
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
            assert_eq!(tab.text_bounds, empty);
            assert_eq!(tab.text_layout_bounds, empty);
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
