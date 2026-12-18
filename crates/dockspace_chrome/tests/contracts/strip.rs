use super::*;

#[test]
fn absent_slots_match_v07_label_and_button_edges_exactly() {
    let items = members(4);
    for direction in [Ltr, Rtl] {
        for padding in [0.0, 4.0, 10.0, 20.0, 10.125] {
            for (width, count, offset) in [
                (8.0, 1, 0.0),
                (320.0, 4, 0.0),
                (200.0, 4, 101.25),
                (195.5, 4, 97.125),
            ] {
                let header = rect(-40.25, 2.0, width, 24.0);
                let config = TabStripConfig {
                    tab_horizontal_padding: padding,
                    ..TabStripConfig::default()
                };
                let req = TabStripRequest::new(header, &items[..count])
                    .direction(direction)
                    .scroll_offset(offset)
                    .config(config);
                let strip = req.solve(|_| TabMeasurement::new(80.25).with_closable(true));
                for missing in [0.0, -1.0, f64::INFINITY, f64::NAN] {
                    assert_eq!(
                        strip,
                        req.solve(|_| TabMeasurement::new(80.25)
                            .with_closable(true)
                            .with_leading(missing)
                            .with_status(missing))
                    );
                }
                for tab in &strip.tabs {
                    let full = tab.full_bounds;
                    let expected_width = (80.25 + padding + 18.0).min(width);
                    assert_eq!(full.width().to_bits(), expected_width.to_bits());
                    let (left, right) = (full.x(), full.max().x());
                    let pad = (padding * 0.5).max(2.0);
                    let inset = (padding * 0.25).clamp(2.0, 4.0);
                    let (lo, hi, button) = match direction {
                        Ltr => {
                            let start = (left + pad).min(right);
                            (start, (right - 18.0 - pad).max(start), right - 18.0 - inset)
                        }
                        Rtl => {
                            let start = (right - pad).max(left);
                            ((left + pad + 18.0).min(start), start, left + inset)
                        }
                    };
                    let text =
                        LogicalRect::from_min_max(point(lo, full.y()), point(hi, full.max().y()))
                            .unwrap();
                    assert_eq!(tab.text_layout_bounds(), text);
                    assert_eq!(tab.text_bounds(), text.clamp_to(tab.visible_bounds));
                    assert_eq!(
                        tab.trailing_slot_bounds(),
                        rect(button, full.y(), 18.0, full.height()).intersect(tab.visible_bounds)
                    );
                }
            }
        }
    }
}

#[test]
fn measurement_matrix_preserves_priority_and_mirrors_every_slot() {
    let items = members(1);
    for mask in 0u8..64 {
        let flag = |bit: u8| mask & (1u8 << bit) != 0;
        let config = TabStripConfig {
            reserve_close_slot: flag(0),
            close_button_extent: if flag(1) { 18.0 } else { 0.0 },
            ..TabStripConfig::default()
        };
        let m = TabMeasurement::new(60.0)
            .with_leading(if flag(2) { 14.0 } else { 0.0 })
            .with_status(if flag(3) { 6.0 } else { 0.0 })
            .with_closable(flag(4))
            .with_reserve_trailing_slot(flag(5));
        let reserved = flag(0) || flag(4) || flag(5);
        let natural = 80.0
            + if flag(2) { 18.0 } else { 0.0 }
            + if flag(3) { 10.0 } else { 0.0 }
            + if reserved {
                config.close_button_extent
            } else {
                0.0
            };
        for width in [
            1.0, 4.0, 8.0, 18.0, 30.0, 39.0, 47.0, 52.0, 56.0, 60.0, 68.0, 140.0,
        ] {
            let header = rect(6.0, 0.0, width, 25.0);
            let solve = |dir| {
                let strip = TabStripRequest::new(header, &items)
                    .direction(dir)
                    .config(config)
                    .solve(|_| m);
                let tab = &strip.tabs[0];
                assert_eq!(
                    tab.full_bounds.width().to_bits(),
                    natural.min(width).to_bits()
                );
                assert_slots(&tab.slots, tab.full_bounds, strip.viewport);
                assert_eq!(
                    tab.trailing_slot().is_some(),
                    reserved && flag(1) && width > 4.0
                );
                assert_eq!(tab.close_slot(), tab.trailing_slot().filter(|_| m.closable));
                if width > 100.0 {
                    assert_eq!(tab.leading_slot_bounds().is_some(), flag(2));
                    assert_eq!(tab.status_slot_bounds().is_some(), flag(3));
                }
                if let Some(button) = tab.trailing_slot_bounds() {
                    let hit = if m.closable {
                        TabStripHit::TabClose(tab.key)
                    } else {
                        TabStripHit::TabBody(tab.key)
                    };
                    assert_eq!(strip.hit_test(button.center()), Some(hit));
                }
                tab.slots
            };
            assert_mirror(&solve(Ltr), &solve(Rtl), header.x() + header.max().x());
        }
    }
}

#[test]
fn partial_icon_clipping_translates_the_layout_center_rigidly() {
    let items = members(3);
    for (direction, sign) in [(Ltr, -1.0), (Rtl, 1.0)] {
        let solve = |offset| {
            TabStripRequest::new(rect(0.0, 0.0, 120.0, 24.0), &items)
                .config(TabStripConfig {
                    overflow_button_extent: 0.0,
                    close_button_extent: 16.0,
                    ..TabStripConfig::default()
                })
                .direction(direction)
                .scroll_offset(offset)
                .solve(|_| {
                    TabMeasurement::new(64.0)
                        .with_leading(16.0)
                        .with_closable(true)
                })
        };
        let base = solve(0.0);
        let first = &base.tabs[0];
        for clipped in [4.0, 8.0, 12.0] {
            for (offset, leading) in [(10.0 + clipped, true), (100.0 + clipped, false)] {
                let strip = solve(offset);
                let tab = &strip.tabs[0];
                let slot = |t: &SolvedTabItem| {
                    if leading {
                        t.leading_slot().unwrap()
                    } else {
                        t.close_slot().unwrap()
                    }
                };
                let current = slot(tab);
                assert_eq!(
                    current.center(),
                    point(slot(first).center().x() + sign * offset, 12.0)
                );
                assert_eq!(
                    current.visible_bounds.unwrap().width().to_bits(),
                    (16.0 - clipped).to_bits()
                );
                assert_ne!(current.center(), current.visible_bounds.unwrap().center());
            }
        }
    }
}

#[test]
fn gaps_and_drop_slots_use_full_member_order_and_ignore_selected_hover() {
    let mut items = members(7);
    for i in [1, 3, 5] {
        items[i].visible = false;
    }
    let surface = SurfaceId::const_new::<4>();
    let tabs = NodeId::const_new::<7>();
    for dir in [Ltr, Rtl] {
        let config = TabStripConfig {
            min_tab_width: 50.0,
            max_tab_width: 50.0,
            overflow_button_extent: 0.0,
            ..TabStripConfig::default()
        };
        let header = rect(10.0, 5.0, 120.0, 12.0);
        let request = TabStripRequest::new(header, &items)
            .direction(dir)
            .config(config);
        let strip = request
            .scroll_offset(42.0)
            .solve(|_| TabMeasurement::default());
        let physical = |dx: f64| if dir == Ltr { 10.0 + dx } else { 130.0 - dx };
        for (i, offset) in [0.0, 10.0, 10.0, 62.0, 62.0, 114.0, 114.0, 120.0]
            .into_iter()
            .enumerate()
        {
            assert_eq!(strip.gap_x(i), Some(physical(offset)));
            let marker = strip.gap_bounds(i, 4.0, 100.0).unwrap();
            assert_eq!(
                marker,
                rect((physical(offset) - 2.0).clamp(10.0, 126.0), 10.5, 4.0, 1.0)
            );
        }
        assert_eq!(strip.gap_bounds(0, f64::NAN, 1.0), None);
        assert_eq!(strip.gap_bounds(7, 999.0, 0.0), Some(header));
        assert_eq!(strip.gap_x(items.len() + 1), None);
        assert_eq!(strip.gap_bounds(items.len() + 1, 2.0, 0.0), None);
        let start = request.solve(|_| TabMeasurement::default());
        for (dx, index, hovered_tab) in [
            (1.0, 0, None),
            (51.0, 2, None),
            (54.0, 2, Some(items[2].key)),
            (77.0, 4, Some(items[2].key)),
        ] {
            assert_eq!(
                start.drop_slot_at(surface, tabs, point(physical(dx), 9.0)),
                TabDropHit::Gap(TabDropSlot {
                    surface,
                    tabs_node: tabs,
                    index,
                    hovered_tab
                })
            );
        }
        assert_eq!(
            start.drop_slot_at(surface, tabs, point(5.0, 0.0)),
            TabDropHit::Outside
        );
        let hidden = [items[1].clone()];
        for slice in [&hidden[..], &[]] {
            let empty = TabStripRequest::new(header, slice)
                .direction(dir)
                .solve(|_| unreachable!());
            assert_eq!(empty.gap_x(0), Some(physical(0.0)));
            assert_eq!(empty.gap_x(slice.len()), Some(physical(0.0)));
            assert_eq!(empty.gap_x(slice.len() + 1), None);
            assert_eq!(empty.gap_bounds(slice.len() + 1, 2.0, 0.0), None);
            assert_eq!(empty.drop_index_at(header.center()), slice.len());
        }
        let tiny = TabStripRequest::new(rect(0.0, 0.0, 8.0, 0.5), &items)
            .direction(dir)
            .solve(|_| TabMeasurement::default());
        assert_eq!(tiny.gap_x(0), None);
        assert_eq!(tiny.gap_bounds(1, 1.0, 99.0), None);
        assert_eq!(
            tiny.drop_slot_at(surface, tabs, tiny.header_bounds.center()),
            TabDropHit::Blocked
        );
    }
}

#[test]
fn edge_scroll_uses_the_visible_viewport_in_both_directions() {
    let items = members(10);
    let header = rect(-100.0, 0.0, 300.0, 24.0);
    let clip = rect(0.0, 0.0, 200.0, 24.0);
    for (dir, sign) in [(Ltr, 1.0), (Rtl, -1.0)] {
        let strip = TabStripRequest::new(header, &items)
            .direction(dir)
            .config(TabStripConfig {
                overflow_button_extent: 0.0,
                ..Default::default()
            })
            .solve(|_| TabMeasurement::default());
        assert_eq!(strip.viewport, header);
        let factor = |x| strip.edge_scroll_factor_clipped(point(x, 12.0), clip, 100.0);
        assert!((factor(1.0) + 0.98 * sign).abs() < 1e-12);
        assert!((factor(199.0) - 0.98 * sign).abs() < 1e-12);
        assert!(factor(-1.0).abs() < 1e-12);
        assert!(strip.edge_scroll_factor(point(1.0, 12.0), 100.0).abs() < 1e-12);
    }
}

#[test]
fn bands_and_scroll_ramps_are_logical_even_on_tiny_viewports() {
    let items = members(4);
    let leading = [HeaderActionSlot::new(HeaderActionId::TabList, 10.0, 1)];
    let trailing = [HeaderActionSlot::new(HeaderActionId::Close, 14.0, 2)];
    for (dir, sign) in [(Ltr, 1.0), (Rtl, -1.0)] {
        let strip = TabStripRequest::new(rect(0.0, 0.0, 160.0, 24.0), &items)
            .direction(dir)
            .leading_actions(&leading)
            .trailing_actions(&trailing)
            .solve(|_| TabMeasurement::new(80.0));
        let band = strip.leading_band().unwrap();
        assert_eq!(
            Some(band),
            strip.visible_action_bounds(HeaderActionId::TabList, band)
        );
        assert_eq!(
            strip
                .trailing_band()
                .unwrap()
                .intersect(strip.overflow_menu.unwrap()),
            strip.overflow_menu
        );
        assert_eq!(
            strip.edge_scroll_factor(band.center(), 8.0).to_bits(),
            0.0f64.to_bits()
        );
        let tiny = TabStripRequest::new(rect(0.0, 0.0, 32.0, 0.5), &items)
            .direction(dir)
            .solve(|_| TabMeasurement::default());
        assert_eq!(
            tiny.gap_bounds(0, 2.0, 100.0).unwrap().height().to_bits(),
            0.5f64.to_bits()
        );
        for s in [&strip, &tiny] {
            let v = s.viewport;
            let zone = v.width() * 0.25;
            let factor = |x, edge| s.edge_scroll_factor(point(x, v.center().y()), edge);
            for (x, f) in [
                (v.x(), -1.0),
                (v.x() + zone / 2.0, -0.5),
                (v.center().x(), 0.0),
                (v.max().x() - zone / 2.0, 0.5),
            ] {
                assert!((factor(x, 100.0) - f * sign).abs() < 1e-12);
            }
            for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
                assert!(factor(v.x(), invalid).abs() < 1e-12);
            }
        }
    }
}
