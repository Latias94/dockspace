//! Property-based geometry & hit-testing invariants for `dockspace_chrome`.

use dockspace::{ItemId, LayoutDirection, LogicalPoint, LogicalRect, TabKey, TabMemberInfo};
use dockspace_chrome::{
    ContentSlotSpec, HeaderActionId, HeaderActionSlot, SolvedPopupMenu, SolvedTabStrip,
    TabStripConfig, TabStripDropHit, TabStripHit, effective_close_inset, solve_content_slots,
};
use proptest::prelude::*;

fn member(id: u64) -> TabMemberInfo {
    let item = ItemId::try_from(id).unwrap();
    TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        layout_title: None,
        visible: true,
        selected: false,
        pinned: false,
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
                .close_bounds()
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
    #[test]
    fn slot_layout_is_disjoint_mirrored_and_independent_of_clipping(
        width in 0u16..1024,
        sizes in prop::array::uniform8(0u16..160),
        clip_start in 0u16..1024,
        clip_width in 0u16..1024,
    ) {
        // Binary fractions make exact mirror assertions possible without an epsilon.
        let [before,after,icon,gap,badge,space,button,inset] = sizes.map(|v| f64::from(v)*0.25);
        let full = LogicalRect::new(-17.5, 10.0, f64::from(width)*0.25, 24.0).unwrap();
        let clip = LogicalRect::new(full.x()+f64::from(clip_start)*0.25, 11.0, f64::from(clip_width)*0.25, 20.0).unwrap();
        let mirror = |r:LogicalRect| LogicalRect::new(full.x()+full.max().x()-r.max().x(),r.y(),r.width(),r.height()).unwrap();
        let spec = ContentSlotSpec::default().with_padding(before,after).with_leading(icon,gap)
            .with_status(badge,space).with_trailing(button,inset);
        let solve = |clip,dir| {
            let slots = solve_content_slots(full,clip,dir,spec);
            [slots.leading,Some(slots.text),slots.status,slots.trailing]
        };
        let ltr=solve(clip,LayoutDirection::Ltr);
        let rtl=solve(mirror(clip),LayoutDirection::Rtl);
        let original=solve(full,LayoutDirection::Ltr);
        for (i, slot) in ltr.iter().enumerate() {
            prop_assert_eq!(slot.map(|s|s.layout_bounds), original[i].map(|s|s.layout_bounds));
            prop_assert_eq!(slot.map(|s|mirror(s.layout_bounds)), rtl[i].map(|s|s.layout_bounds));
            prop_assert_eq!(slot.and_then(|s|s.visible_bounds.map(mirror)),rtl[i].and_then(|s|s.visible_bounds));
            if let Some(slot)=slot {
                let layout=slot.layout_bounds;
                prop_assert_eq!(layout,layout.clamp_to(full));
                prop_assert_eq!(slot.visible_bounds,layout.intersect(clip));
                for other in ltr[..i].iter().flatten() {
                    prop_assert_eq!(layout.intersect(other.layout_bounds),None);
                }
            }
        }
    }

    #[test]
    fn tab_strip_geometry_controls_and_hit_testing_stay_in_bounds_and_consistent(
        header_w in 0.0f64..1400.0,
        header_h in 1.0f64..80.0,
        member_specs in prop::collection::vec((0.0f64..350.0, any::<bool>(), any::<bool>()), 0..24),
        scroll_offset in -200.0f64..5000.0,
        rtl in any::<bool>(),
        reserve_close_slot in any::<bool>(),
        padding in prop_oneof![Just(20.0), Just(4.0), 0.0f64..32.0],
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
                    pinned: false,
                }
            })
            .collect();

        let widths: Vec<f64> = member_specs.iter().map(|&(w, _, _)| w).collect();
        let closable: Vec<bool> = member_specs.iter().map(|&(_, _, c)| c).collect();

        let config = TabStripConfig {
            reserve_close_slot, tab_horizontal_padding: padding, ..TabStripConfig::default()
        };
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

            let inset = effective_close_inset(config.tab_horizontal_padding);
            let layout_slot = (closable[tab.ordinal] || reserve_close_slot).then(|| {
                let x = if rtl {
                    tab.full_bounds.x() + inset
                } else {
                    tab.full_bounds.max().x() - config.close_button_extent - inset
                };
                LogicalRect::new(x, header.y(), config.close_button_extent, header.height()).unwrap()
            }).and_then(|close| close.intersect(tab.full_bounds));
            let expected_slot = layout_slot.and_then(|close| close.intersect(tab.visible_bounds));
            prop_assert_eq!(tab.trailing_slot_bounds(), expected_slot);
            if let Some(slot) = expected_slot {
                prop_assert_eq!(slot.intersect(tab.text_layout_bounds()), None);
            }
            let expected_close = expected_slot.filter(|paint| {
                closable[tab.ordinal] && paint.contains(layout_slot.unwrap().center())
            });
            prop_assert_eq!(tab.close_bounds(), expected_close);

            // Probe the half-open close interval and its adjacent body cells, including clipping.
            let visible = tab.visible_bounds;
            let close_probes = expected_slot.into_iter().flat_map(|close| [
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
                    prop_assert_eq!(strip.drop_hit_at(point), TabStripDropHit::Gap {
                        index: strip.drop_index_at(point), hovered: Some(tab.key),
                    });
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
        let ordinals: Vec<_> = midpoints.iter().map(|&(i,_)|i).collect();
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
            prop_assert_eq!(strip.drop_index_at(pt), dockspace::resolve_tab_gap_index(members.len(), &ordinals, &midpoints, unscrolled_x));
            prop_assert_eq!(strip.drop_index_at(pt), expected, "wrong full-member gap at {:?}", pt);
        }
    }

    #[test]
    fn action_budget_keeps_controls_disjoint_and_mirrored(
        origin in -400.0f64..400.0,
        width in 0.1f64..600.0,
        spacing in prop_oneof![Just(0.0), 0.0f64..6.0],
        specs in prop::collection::vec((0.1f64..64.0, 0u8..5), 0..16),
        split in 0usize..16,
    ) {
        let header = LogicalRect::new(origin, 2.1, width, 24.1).unwrap();
        let members = [member(1), member(2), member(3)];
        let slots: Vec<_> = specs.iter().enumerate().map(|(index, &(width, priority))| {
            HeaderActionSlot::new(HeaderActionId::Custom(index as u32), width, priority)
        }).collect();
        let (leading, trailing) = slots.split_at(split.min(slots.len()));
        let config = TabStripConfig { spacing, action_spacing: spacing, ..TabStripConfig::default() };
        let solve = |direction| SolvedTabStrip::solve_with_actions(
            header, &members, 19.0, direction, config, leading, trailing, |_| true, |_| 250.0,
        );
        let ltr = solve(LayoutDirection::Ltr);
        let rtl = solve(LayoutDirection::Rtl);
        prop_assert_eq!(&ltr.hidden_actions, &rtl.hidden_actions);
        let regions = |strip: &SolvedTabStrip| {
            [strip.overflow_menu, strip.scroll_forward, strip.scroll_backward]
                .into_iter().flatten()
                .chain(slots.iter().filter_map(|slot| strip.action_bounds(slot.id)))
                .chain([strip.viewport])
                .collect::<Vec<_>>()
        };
        for strip in [&ltr, &rtl] {
            let count = strip.leading_actions.len() + strip.trailing_actions.len();
            prop_assert_eq!(count + strip.hidden_actions.len(), slots.len());
            let menu = strip.overflow_menu.expect("three 220-point tabs always overflow");
            prop_assert!((menu.width() - header.width().min(config.overflow_button_extent)).abs() < 1e-10);
            let parts = regions(strip);
            for (index, bounds) in parts.iter().enumerate() {
                prop_assert_eq!(*bounds, bounds.clamp_to(header));
                for other in &parts[..index] {
                    prop_assert_eq!(bounds.intersect(*other), None);
                }
                if index + 1 < parts.len() {
                    prop_assert_eq!(strip.drop_hit_at(bounds.center()), TabStripDropHit::Blocked);
                }
            }
        }
        prop_assert_eq!(regions(&ltr).len(), regions(&rtl).len());
        for (normal, mirrored) in regions(&ltr).into_iter().zip(regions(&rtl)) {
            let axis = 2.0 * header.center().x();
            prop_assert!((normal.x() + mirrored.max().x() - axis).abs() < 1e-10);
            prop_assert!((normal.max().x() + mirrored.x() - axis).abs() < 1e-10);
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
        rtl in any::<bool>(),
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
            (center.x(), center.y() - anchor_h * 0.5),
        ];

        for (x, y) in anchor_origins {
            let anchor = LogicalRect::new(x, y, anchor_w, anchor_h).expect("anchor");
            let popup = SolvedPopupMenu::solve_in_direction(
                anchor, plane, &members, 24.0, width, max_height, 6.0, scroll_offset,
                if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr },
            );
            prop_assert_eq!(
                popup.bounds, popup.bounds.clamp_to(plane),
                "popup with anchor {:?} must fit plane {:?}", anchor, plane
            );
            prop_assert!(popup.scroll_offset >= 0.0 && popup.scroll_offset <= popup.max_scroll_offset);
            if anchor.y() - plane.y() >= 24.0 || plane.max().y() - anchor.max().y() >= 24.0 {
                prop_assert_eq!(popup.bounds.intersect(anchor), None);
            }
        }
    }
}
