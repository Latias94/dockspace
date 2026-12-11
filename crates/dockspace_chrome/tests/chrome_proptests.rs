//! Property-based geometry & hit-testing invariants for `dockspace_chrome`.

use dockspace::{ItemId, LayoutDirection, LogicalPoint, LogicalRect, TabKey, TabMemberInfo};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripConfig, TabStripHit};
use proptest::prelude::*;

fn member(id: u64) -> TabMemberInfo {
    let item = ItemId::try_from(id).unwrap();
    TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        layout_title: None,
        visible: true,
        selected: false,
    }
}

#[test]
fn lone_pop_out_tab_keeps_its_body_and_close_hit_targets_after_shrink() {
    let mut active = member(2);
    active.selected = true;
    let hidden = TabMemberInfo {
        visible: false,
        ..member(1)
    };
    let key = active.key;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (width, scroll) in [(480.0, 0.0), (96.0, 0.0), (54.0, 300.0)] {
            let header = LogicalRect::new(-260.0, 24.0, width, 28.0).unwrap();
            let strip = SolvedTabStrip::solve(
                header,
                &[hidden.clone(), active.clone()],
                scroll,
                direction,
                TabStripConfig::default(),
                |_| true,
                |_| 480.0,
            );
            let tab = &strip.tabs[0];
            assert_eq!(tab.ordinal, 1);
            let close = tab
                .close_bounds
                .expect("the tab must remain closeable without scrolling");
            let body_x = if direction == LayoutDirection::Ltr {
                tab.visible_bounds.x() + 2.0
            } else {
                tab.visible_bounds.max().x() - 2.0
            };
            let body = LogicalPoint::new(body_x, header.center().y()).unwrap();
            assert_eq!(strip.hit_test(body), Some(TabStripHit::TabBody(key)));
            assert_eq!(
                strip.hit_test(close.center()),
                Some(TabStripHit::TabClose(key))
            );
            assert!(!strip.can_scroll_backward && !strip.can_scroll_forward);
            assert_eq!(strip.drop_index_at(body), 1);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn tab_strip_geometry_controls_and_hit_testing_stay_in_bounds_and_consistent(
        header_w in 0.0f64..1400.0,
        header_h in 1.0f64..80.0,
        member_specs in prop::collection::vec((0.0f64..350.0, any::<bool>(), any::<bool>()), 0..24),
        scroll_offset in -200.0f64..5000.0,
        rtl in any::<bool>(),
        reserve_close_slot in any::<bool>(),
    ) {
        let header = LogicalRect::new(10.0, 20.0, header_w, header_h).expect("header");
        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };

        let mut selected_assigned = false;
        let members: Vec<TabMemberInfo> = member_specs
            .iter()
            .enumerate()
            .map(|(i, &(_, visible, want_sel))| {
                let sel = visible && want_sel && !selected_assigned;
                if sel {
                    selected_assigned = true;
                }
                TabMemberInfo {
                    key: TabKey::Item(ItemId::try_from((i as u64) + 1).unwrap()),
                    item: Some(ItemId::try_from((i as u64) + 1).unwrap()),
                    layout_title: None,
                    visible,
                    selected: sel,
                }
            })
            .collect();

        let widths: Vec<f64> = member_specs.iter().map(|&(w, _, _)| w).collect();
        let closable: Vec<bool> = member_specs.iter().map(|&(_, _, c)| c).collect();

        let config = TabStripConfig { reserve_close_slot, ..TabStripConfig::default() };
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            scroll_offset,
            dir,
            config,
            |m| {
                let idx = (m.key.item().expect("item").get() as usize) - 1;
                closable[idx]
            },
            |m| {
                let idx = (m.key.item().expect("item").get() as usize) - 1;
                widths[idx]
            },
        );

        let eps = 1e-4;
        assert!(strip.scroll_offset >= 0.0 && strip.scroll_offset <= strip.max_scroll_offset + eps);

        // Overflow controls must NEVER protrude outside `header_bounds` (even when `header_w == 0`).
        for ctrl in [strip.scroll_backward, strip.scroll_forward, strip.overflow_menu]
            .into_iter()
            .flatten()
        {
            assert!(ctrl.x() >= header.x() - eps);
            assert!(ctrl.max().x() <= header.max().x() + eps);
            assert!(ctrl.y() >= header.y() - eps);
            assert!(ctrl.max().y() <= header.max().y() + eps);
        }

        // Every solved visible tab preserves its true original `members` ordinal and fits in viewport.
        for tab in &strip.tabs {
            assert!(tab.ordinal < members.len());
            assert_eq!(members[tab.ordinal].key, tab.key);
            assert!(members[tab.ordinal].visible);
            assert!(tab.visible_bounds.x() >= strip.viewport.x() - eps);
            assert!(tab.visible_bounds.max().x() <= strip.viewport.max().x() + eps);

            let expected_close = closable[tab.ordinal].then(|| {
                let x = if rtl {
                    tab.full_bounds.x() + 4.0
                } else {
                    tab.full_bounds.max().x() - config.close_button_extent - 4.0
                };
                LogicalRect::new(x, header.y(), config.close_button_extent, header.height()).unwrap()
            }).and_then(|close| close.intersect(tab.visible_bounds));
            prop_assert_eq!(tab.close_bounds, expected_close);

            // Probe the half-open close interval and its adjacent body cells, including clipping.
            let visible = tab.visible_bounds;
            let close_probes = expected_close.into_iter().flat_map(|close| [
                close.x().next_down(), close.x(), close.center().x(),
                close.max().x().next_down(), close.max().x(),
            ]);
            for x in [visible.x(), visible.center().x(), visible.max().x().next_down()]
                .into_iter().chain(close_probes)
            {
                let point = LogicalPoint::new(x, header.center().y()).unwrap();
                if visible.contains(point) {
                    let expected = if expected_close.is_some_and(|close| close.contains(point)) {
                        TabStripHit::TabClose(tab.key)
                    } else {
                        TabStripHit::TabBody(tab.key)
                    };
                    prop_assert_eq!(strip.hit_test(point), Some(expected));
                }
            }
        }

        // Build midpoints for the entire strip from the input, preserving full-member ordinals
        // for tabs offscreen and gaps where hidden members occur.
        let mut start = 0.0;
        let mut midpoints = Vec::new();
        let visible_count = member_specs.iter().filter(|(_, visible, _)| *visible).count();
        for (ordinal, &(label_width, visible, can_close)) in member_specs.iter().enumerate() {
            if visible {
                let close = if can_close || reserve_close_slot { config.close_button_extent } else { 0.0 };
                let width = (label_width + config.tab_horizontal_padding + close)
                    .clamp(config.min_tab_width, config.max_tab_width);
                let width = if visible_count == 1 { width.min(header.width()) } else { width };
                midpoints.push((ordinal, start + width * 0.5));
                start += width + config.spacing;
            }
        }
        for step in 0..=16 {
            let x = header.x() + header.width() * f64::from(step) / 16.0;
            let pt = LogicalPoint::new(x, header.center().y()).expect("point");
            let from_leading_edge = if rtl {
                strip.viewport.max().x() - x
            } else {
                x - strip.viewport.x()
            };
            let unscrolled_x = strip.scroll_offset + from_leading_edge.clamp(0.0, strip.viewport.width());
            let expected = midpoints.iter()
                .find(|&&(_, midpoint)| midpoint > unscrolled_x)
                .map_or(members.len(), |&(ordinal, _)| ordinal);
            prop_assert_eq!(strip.drop_index_at(pt), expected, "wrong full-member gap at {:?}", pt);
        }
    }

    #[test]
    fn popup_geometry_stays_in_bounds_with_off_plane_anchors(
        plane_x in -800.0f64..-100.0,
        plane_y in 10.0f64..800.0,
        plane_w in 0.0f64..640.0,
        plane_h in 0.0f64..480.0,
        anchor_w in 1.0f64..150.0,
        anchor_h in 1.0f64..80.0,
        gap in 1.0f64..240.0,
        width in 0.0f64..800.0,
        max_height in 12.0f64..280.0,
        scroll_offset in -100.0f64..1000.0,
        visibility in prop::collection::vec(any::<bool>(), 0..24),
    ) {
        let members: Vec<_> = visibility
            .iter()
            .enumerate()
            .map(|(i, &visible)| TabMemberInfo { visible, ..member(i as u64 + 1) })
            .collect();
        let plane = LogicalRect::new(plane_x, plane_y, plane_w, plane_h).expect("plane");
        let center = plane.center();
        let anchor_origins = [
            (plane.x() - gap - anchor_w, center.y()),
            (plane.max().x() + gap, center.y()),
            (center.x(), plane.y() - gap - anchor_h),
            (center.x(), plane.max().y() + gap),
        ];

        for (x, y) in anchor_origins {
            let anchor = LogicalRect::new(x, y, anchor_w, anchor_h).expect("anchor");
            let popup = SolvedPopupMenu::solve(
                anchor, plane, &members, 24.0, width, max_height, 6.0, scroll_offset,
            );
            prop_assert_eq!(
                popup.bounds, popup.bounds.clamp_to(plane),
                "popup with anchor {:?} must fit plane {:?}", anchor, plane
            );
            prop_assert!(popup.scroll_offset >= 0.0 && popup.scroll_offset <= popup.max_scroll_offset);
        }
    }
}
