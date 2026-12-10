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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn tab_strip_geometry_controls_and_hit_testing_stay_in_bounds_and_consistent(
        header_w in 0.0f64..1400.0,
        header_h in 1.0f64..80.0,
        member_specs in prop::collection::vec((0.0f64..350.0, any::<bool>(), any::<bool>()), 0..24),
        scroll_offset in -200.0f64..5000.0,
        rtl in any::<bool>(),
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

        let strip = SolvedTabStrip::solve(
            header,
            &members,
            scroll_offset,
            dir,
            TabStripConfig::default(),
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

            if let Some(close) = tab.close_bounds {
                assert!(close.width() > 0.0 && close.height() > 0.0);
                let hit = strip.hit_test(close.center());
                assert_eq!(hit, Some(TabStripHit::TabClose(tab.key)));
            }
        }

        // Sample points across header: `drop_index_at` is always in `0..=members.len()`.
        for step in 0..=8 {
            let x = header.x() + header.width() * f64::from(step) / 8.0;
            let pt = LogicalPoint::new(x, header.center().y()).expect("pt");
            let idx = strip.drop_index_at(pt);
            assert!(idx <= members.len(), "drop index {idx} out of 0..={}", members.len());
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
