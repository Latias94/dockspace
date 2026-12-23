use super::*;
use dockspace::ItemId;

fn member(id: u64, selected: bool) -> TabMemberInfo {
    TabMemberInfo {
        key: TabKey::Item(ItemId::try_from(id).unwrap()),
        item: Some(ItemId::try_from(id).unwrap()),
        layout_title: None,
        visible: true,
        selected,
        pinned: false,
    }
}

#[test]
fn actions_retain_priority_then_input_order_and_preserve_menu_access() {
    use HeaderActionId::{Float, PaneMenu, Pin, Zoom};
    let members = [member(1, true), member(2, false)];
    let config = TabStripConfig {
        action_spacing: 2.0,
        ..TabStripConfig::default()
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let solve = |width, pin_priority| {
            SolvedTabStrip::solve_with_actions(
                LogicalRect::new(5.1, 6.0, width, 24.0).unwrap(),
                &members,
                0.0,
                direction,
                config,
                &[
                    HeaderActionSlot::new(Zoom, 20.0, 2),
                    HeaderActionSlot::new(Pin, 20.0, pin_priority),
                ],
                &[
                    HeaderActionSlot::new(Float, 20.0, 2),
                    HeaderActionSlot::new(PaneMenu, 20.0, 2),
                ],
                |_| true,
                |_| 10.0,
            )
        };
        let tied = solve(100.0, 2);
        assert_eq!(tied.hidden_actions, [Float, PaneMenu]);
        assert_eq!(tied.leading_actions[0].id, Zoom);
        assert_eq!(tied.leading_actions[1].id, Pin);
        assert_eq!(tied.trailing_actions, []);
        assert!((tied.viewport.width() - 32.0).abs() < 1e-12);
        assert_eq!(tied.action_bounds(Float), None);
        assert_eq!(solve(100.0, 1).trailing_actions[0].id, Float);
        let priority = solve(100.0, 3);
        assert_eq!(priority.hidden_actions, [Float, PaneMenu]);
        assert_eq!(priority.leading_actions[1].id, Pin);
        assert_eq!(priority.trailing_actions, []);
        let reduced = solve(160.0, 2);
        assert_eq!(reduced.hidden_actions, []);
        assert!(reduced.overflow_menu.is_some());
        assert!(reduced.scroll_backward.is_none());
        for width in [0.25, 12.0, 24.0, 55.0, 64.1] {
            let strip = solve(width, 3);
            assert_eq!(strip.hidden_actions.len(), 4);
            let menu = strip.overflow_menu.unwrap();
            assert!((menu.width() - width.min(24.0)).abs() < 1e-12);
            assert_eq!(strip.drop_hit_at(menu.center()), TabStripDropHit::Blocked);
        }
    }
}

#[test]
fn first_valid_action_wins_and_lone_tab_uses_the_remaining_width() {
    use HeaderActionId::{Float, PaneMenu, Pin, Zoom};
    let members = [
        member(1, true),
        TabMemberInfo {
            visible: false,
            ..member(2, false)
        },
    ];
    let header = LogicalRect::new(10.0, 20.0, 100.0, 24.0).unwrap();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut measured = Vec::new();
        let strip = SolvedTabStrip::solve_with_actions(
            header,
            &members,
            999.0,
            direction,
            TabStripConfig {
                action_spacing: f64::NAN,
                ..TabStripConfig::default()
            },
            &[
                HeaderActionSlot::new(Float, 0.0, 1),
                HeaderActionSlot::new(Pin, -1.0, 1),
                HeaderActionSlot::new(PaneMenu, f64::INFINITY, 1),
                HeaderActionSlot::new(Zoom, 20.0, 1),
            ],
            &[
                HeaderActionSlot::new(Zoom, 80.0, 255),
                HeaderActionSlot::new(Pin, f64::NAN, 1),
                HeaderActionSlot::new(PaneMenu, 24.0, 1),
            ],
            |_| true,
            |member| {
                measured.push(member.key);
                300.0
            },
        );
        assert_eq!(measured, [members[0].key]);
        assert_eq!(strip.hidden_actions, []);
        assert_eq!(strip.leading_actions.len(), 1);
        assert_eq!(strip.trailing_actions.len(), 1);
        assert!((strip.action_bounds(Zoom).unwrap().width() - 20.0).abs() < f64::EPSILON);
        assert!((strip.viewport.width() - 56.0).abs() < f64::EPSILON);
        assert_eq!(strip.tabs[0].full_bounds, strip.viewport);
        assert!(strip.overflow_menu.is_none());
        assert_eq!(strip.drop_hit_at(header.max()), TabStripDropHit::Outside);
        let close = strip.tabs[0].close_bounds().unwrap().center();
        assert_eq!(
            strip.drop_hit_at(close),
            TabStripDropHit::Gap {
                index: 2,
                hovered: Some(members[0].key),
            }
        );
    }
}

#[test]
fn strip_overflow_emits_controls_and_hit_tests() {
    let header = LogicalRect::new(0.0, 0.0, 220.0, 30.0).unwrap();
    let members = vec![
        member(1, true),
        member(2, false),
        member(3, false),
        member(4, false),
    ];
    let strip = SolvedTabStrip::solve(
        header,
        &members,
        0.0,
        LayoutDirection::Ltr,
        TabStripConfig::default(),
        |_| true,
        |_| 80.0,
    );
    assert!(strip.max_scroll_offset > 0.0);
    assert!(strip.overflow_menu.is_some());
    let menu_center = strip.overflow_menu.unwrap().center();
    assert_eq!(strip.hit_test(menu_center), Some(TabStripHit::OverflowMenu));
    let first_tab = &strip.tabs[0];
    assert_eq!(
        strip.hit_test(first_tab.text_bounds().center()),
        Some(TabStripHit::TabBody(TabKey::Item(ItemId::const_new::<1>())))
    );
}

#[test]
fn close_slot_keeps_width_and_label_bounds_stable_on_hover() {
    let header = LogicalRect::new(0.0, 0.0, 400.0, 30.0).unwrap();
    let members = [member(1, true)];
    let config = TabStripConfig {
        reserve_close_slot: true,
        ..TabStripConfig::default()
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let solve = |config, close_visible| {
            SolvedTabStrip::solve(
                header,
                &members,
                0.0,
                direction,
                config,
                |_| close_visible,
                |_| 100.0,
            )
        };
        let hidden = solve(config, false);
        let shown = solve(config, true);
        assert_eq!(hidden.tabs[0].full_bounds, shown.tabs[0].full_bounds);
        assert_eq!(
            hidden.tabs[0].text_layout_bounds(),
            shown.tabs[0].text_layout_bounds()
        );
        let close = shown.tabs[0].close_bounds().unwrap();
        assert_eq!(hidden.tabs[0].close_bounds(), None);
        assert_eq!(hidden.tabs[0].trailing_slot_bounds(), Some(close));
        assert_eq!(shown.tabs[0].trailing_slot_bounds(), Some(close));
        assert_eq!(
            hidden.hit_test(close.center()),
            Some(TabStripHit::TabBody(members[0].key))
        );
        assert_eq!(
            shown.hit_test(close.center()),
            Some(TabStripHit::TabClose(members[0].key))
        );

        let compact = TabStripConfig {
            reserve_close_slot: false,
            ..config
        };
        assert_eq!(solve(compact, true).tabs, shown.tabs);
        let compact = solve(compact, false);
        assert_eq!(compact.tabs[0].trailing_slot_bounds(), None);
        assert!(
            (shown.tabs[0].full_bounds.width()
                - compact.tabs[0].full_bounds.width()
                - config.close_button_extent)
                .abs()
                < f64::EPSILON
        );
    }
}

#[test]
fn overflow_cues_follow_logical_scroll_order_in_ltr_and_rtl() {
    let members = [
        member(1, true),
        member(2, false),
        member(3, false),
        member(4, false),
    ];
    let config = TabStripConfig::default();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (width, offset, backward, forward, hidden) in [
            (550.0, 110.0, false, false, 0),
            (220.0, 0.0, false, true, 2),
            (220.0, 0.5, false, true, 2),
            (220.0, 110.0, true, true, 1),
            (220.0, 335.5, true, false, 2),
            (220.0, 1_000.0, true, false, 2),
        ] {
            let header = LogicalRect::new(0.0, 0.0, width, 30.0).unwrap();
            let strip = SolvedTabStrip::solve(
                header,
                &members,
                offset,
                direction,
                config,
                |_| true,
                |_| 80.0,
            );
            assert_eq!(strip.can_scroll_backward, backward);
            assert_eq!(strip.can_scroll_forward, forward);
            assert_eq!(strip.overflow_count, hidden);
            assert_eq!(strip.overflow_count, strip.hidden_tabs.len());
        }
    }
}

#[test]
fn narrow_headers_preserve_in_bounds_overflow_menu_and_popup_caps_width() {
    let members = vec![member(1, true), member(2, false), member(3, false)];
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [0.0, 40.0, 60.0] {
            let header = LogicalRect::new(0.0, 0.0, width, 30.0).unwrap();
            let strip = SolvedTabStrip::solve(
                header,
                &members,
                0.0,
                dir,
                TabStripConfig::default(),
                |_| true,
                |_| 90.0,
            );
            if width > 0.0 {
                let menu = strip.overflow_menu.expect("overflow menu preserved");
                assert!(menu.x() >= header.x() - 1e-6);
                assert!(menu.max().x() <= header.max().x() + 1e-6);
                assert_eq!(
                    strip.hit_test(menu.center()),
                    Some(TabStripHit::OverflowMenu)
                );
            }
            let plane = LogicalRect::new(0.0, 0.0, width.max(1.0), 120.0).unwrap();
            let anchor = strip.overflow_menu.unwrap_or(header);
            let popup =
                SolvedPopupMenu::solve(anchor, plane, &members, 24.0, 120.0, 180.0, 4.0, 0.0);
            assert!(
                popup.bounds.width() <= plane.width() + 1e-6,
                "popup width {} exceeded plane width {}",
                popup.bounds.width(),
                plane.width()
            );
        }
    }
}

#[test]
fn drop_index_preserves_full_member_gaps_when_hidden_or_scrolled() {
    let mut members: Vec<_> = (1..=7).map(|id| member(id, false)).collect();
    for index in [0, 2, 4, 6] {
        members[index].visible = false;
    }
    let config = TabStripConfig {
        overflow_button_extent: 0.0,
        spacing: 0.0,
        reserve_close_slot: false,
        ..TabStripConfig::default()
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (width, scroll, gaps) in [
            (
                300.0,
                0.0,
                vec![(5.0, 1), (55.0, 3), (135.0, 5), (215.0, 7)],
            ),
            (60.0, 70.0, vec![(5.0, 3), (55.0, 5)]),
            (60.0, 180.0, vec![(5.0, 5), (55.0, 7)]),
        ] {
            let header = LogicalRect::new(10.0, 20.0, width, 30.0).unwrap();
            let strip = SolvedTabStrip::solve(
                header,
                &members,
                scroll,
                direction,
                config,
                |_| false,
                |_| 60.0,
            );
            for (offset, gap) in gaps {
                let x = match direction {
                    LayoutDirection::Ltr => header.x() + offset,
                    LayoutDirection::Rtl => header.max().x() - offset,
                };
                assert_eq!(
                    strip.drop_index_at(LogicalPoint::new(x, 35.0).unwrap()),
                    gap
                );
            }
        }
    }
    for member in &mut members {
        member.visible = false;
    }
    let header = LogicalRect::new(0.0, 0.0, 300.0, 30.0).unwrap();
    let strip = SolvedTabStrip::solve(
        header,
        &members,
        0.0,
        LayoutDirection::Ltr,
        config,
        |_| false,
        |_| 0.0,
    );
    assert_eq!(strip.drop_index_at(header.center()), members.len());
    assert_eq!(
        strip.drop_hit_at(header.center()),
        TabStripDropHit::Gap {
            index: members.len(),
            hovered: None,
        }
    );
}

#[test]
fn strip_and_popup_sanitize_nonfinite_measurements() {
    let members = [member(1, true), member(2, false)];
    let header = LogicalRect::new(10.0, 10.0, 150.0, 30.0).unwrap();
    let plane = LogicalRect::new(0.0, 0.0, 180.0, 120.0).unwrap();
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            value,
            LayoutDirection::Rtl,
            TabStripConfig {
                min_tab_width: value,
                max_tab_width: value,
                pinned_min_tab_width: Some(value),
                pinned_max_tab_width: Some(value),
                spacing: value,
                action_spacing: value,
                leading_slot_spacing: value,
                status_slot_spacing: value,
                tab_horizontal_padding: value,
                close_button_extent: value,
                overflow_button_extent: value,
                reserve_close_slot: true,
            },
            |_| true,
            |_| value,
        );
        assert_eq!(strip.tabs.len(), 2);
        assert!(
            strip
                .tabs
                .iter()
                .all(|tab| (tab.full_bounds.width() - 1.0).abs() < f64::EPSILON
                    && tab.close_bounds().is_none())
        );
        assert!(strip.max_scroll_offset.is_finite());
        let popup = SolvedPopupMenu::solve_in_direction(
            header,
            plane,
            &members,
            value,
            value,
            value,
            value,
            value,
            LayoutDirection::Rtl,
        );
        assert_eq!(
            popup.bounds,
            LogicalRect::new(header.x(), header.max().y(), 0.0, 12.0).unwrap()
        );
        assert!(popup.max_scroll_offset.is_finite());
    }
}

#[test]
fn text_layout_bounds_preserves_unclipped_origin_when_scrolled_off_left_edge() {
    let members = vec![member(1, true), member(2, false), member(3, false)];
    let header = LogicalRect::new(0.0, 0.0, 200.0, 30.0).unwrap();
    let strip = SolvedTabStrip::solve(
        header,
        &members,
        40.0,
        LayoutDirection::Ltr,
        TabStripConfig::default(),
        |_| true,
        |_| 90.0,
    );
    let first = &strip.tabs[0];
    assert!(first.full_bounds.x() < strip.viewport.x());
    assert!(
        first.text_layout_bounds().x() < strip.viewport.x(),
        "text_layout_bounds must retain unclipped left origin ({:?} vs viewport {:?})",
        first.text_layout_bounds(),
        strip.viewport
    );
    assert!(
        first.text_bounds().x() >= strip.viewport.x() - 1e-6,
        "text_bounds must remain clamped to viewport"
    );
}

#[cfg(feature = "serde")]
#[test]
fn tab_strip_config_serde_roundtrip_and_partial_defaults() {
    let custom = TabStripConfig {
        min_tab_width: 64.0,
        max_tab_width: 180.0,
        pinned_min_tab_width: None,
        pinned_max_tab_width: None,
        tab_horizontal_padding: 16.0,
        close_button_extent: 20.0,
        reserve_close_slot: false,
        overflow_button_extent: 22.0,
        spacing: 4.0,
        action_spacing: 3.0,
        leading_slot_spacing: 2.0,
        status_slot_spacing: 5.0,
    };
    let json = serde_json::to_string(&custom).expect("serialize TabStripConfig");
    let parsed: TabStripConfig = serde_json::from_str(&json).expect("deserialize TabStripConfig");
    assert_eq!(parsed, custom);

    let partial: TabStripConfig =
        serde_json::from_str(r#"{"min_tab_width": 96.0, "reserve_close_slot": false}"#)
            .expect("deserialize partial TabStripConfig");
    assert_eq!(
        partial,
        TabStripConfig {
            min_tab_width: 96.0,
            reserve_close_slot: false,
            ..TabStripConfig::default()
        }
    );
}

#[test]
fn reveal_is_minimal_and_stable_for_variable_height_items() {
    for (extent, current, expected) in [
        (12.0, 0.0, 22.0),
        (12.0, 26.0, 26.0),
        (12.0, 55.0, 30.0),
        (40.0, 0.0, 30.0),
        (40.0, 44.0, 44.0),
        (40.0, 80.0, 50.0),
    ] {
        let reveal = |offset| reveal_scroll_offset(30.0, extent, 20.0, offset, 100.0);
        assert_eq!([reveal(current), reveal(expected)], [expected; 2]);
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            [
                reveal_scroll_offset(bad, 10.0, 5.0, 12.0, 10.0),
                reveal_scroll_offset(20.0, bad, 5.0, 12.0, 10.0),
                reveal_scroll_offset(0.0, 10.0, bad, 12.0, 10.0)
            ],
            [10.0; 3]
        );
        assert_eq!(
            reveal_scroll_offset(20.0, 10.0, 10.0, bad, bad).to_bits(),
            0.0_f64.to_bits()
        );
    }
}

#[test]
fn patch_preserves_omitted_fields_and_normalization_has_no_ui_caps() {
    let base = TabStripConfig {
        max_tab_width: 8192.0,
        ..TabStripConfig::default()
    };
    let patch = TabStripConfigPatch {
        min_tab_width: Some(5000.0),
        leading_slot_spacing: Some(f64::INFINITY),
        status_slot_spacing: Some(-2.0),
        reserve_close_slot: Some(false),
        ..TabStripConfigPatch::default()
    };
    assert!(!patch.is_empty());
    let mut applied = base;
    patch.apply_to(&mut applied);
    assert_eq!(applied, base.with_patch(&patch));
    assert_eq!(
        applied.normalized(),
        TabStripConfig {
            min_tab_width: 5000.0,
            leading_slot_spacing: 0.0,
            status_slot_spacing: 0.0,
            reserve_close_slot: false,
            ..base
        }
    );
}

#[cfg(feature = "serde")]
#[test]
fn sparse_patch_roundtrips_and_rejects_unknown_fields() {
    let empty = TabStripConfigPatch::default();
    assert!(empty.is_empty());
    assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
    let json =
        serde_json::json!({"leading_slot_spacing":1.5,"reserve_close_slot":false,"spacing":0.0});
    let patch: TabStripConfigPatch = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(patch).unwrap(), json);
    let mut config = TabStripConfig::default();
    config.apply_patch(&patch);
    assert_eq!(
        config,
        TabStripConfig {
            leading_slot_spacing: 1.5,
            reserve_close_slot: false,
            spacing: 0.0,
            ..TabStripConfig::default()
        }
    );
    assert!(serde_json::from_str::<TabStripConfigPatch>(r#"{"spacing_typo":4}"#).is_err());
}

#[test]
fn revealing_an_oversized_tab_is_stable_in_either_direction() {
    let members = [member(1, true), member(2, false), member(3, false)];
    let header = LogicalRect::new(0.0, 0.0, 64.0, 24.0).unwrap();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let request = TabStripRequest::new(header, &members).direction(direction);
        let solve = |offset| {
            request
                .scroll_offset(offset)
                .solve(|_| TabMeasurement::new(62.0))
        };
        let key = members[1].key;
        // Each tab is 100 points wide, with 2 points between tabs and a 40-point viewport.
        for (current, expected) in [(0.0, 102.0), (132.0, 132.0), (264.0, 162.0)] {
            let next = solve(current).ensure_tab_visible(key);
            let revealed = solve(next);
            assert_eq!([next, revealed.ensure_tab_visible(key)], [expected; 2]);
            assert_eq!(revealed.tabs[0].key, key);
            assert_eq!(revealed.tabs[0].visible_bounds, revealed.viewport);
        }
    }
}
