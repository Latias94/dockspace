use super::*;
use std::time::Duration;

#[test]
fn invalid_measurements_are_reflexive_and_solve_identically() {
    let items = members(3);
    let header = rect(0., 0., 180., 24.);
    let plane = rect(0., 0., 500., 400.);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1., -0., 0.] {
        let id = HeaderActionId::Close;
        assert!(HeaderActionSlot::try_new(id, bad, 1).is_none());
        let action = HeaderActionSlot::new(id, bad, 1).normalized();
        assert_eq!(action, HeaderActionSlot::disabled(id, 1));
        assert_eq!(action.width.to_bits(), 0);
        let tab = TabMeasurement::new(bad).with_status(bad).with_leading(bad);
        assert_eq!(tab.normalized(), TabMeasurement::default());
        let spec = ContentSlotSpec::default()
            .with_padding(bad, bad)
            .with_status(bad, bad)
            .with_leading(bad, bad)
            .with_trailing(bad, bad);
        assert_eq!(spec.normalized(), ContentSlotSpec::default());
        assert_eq!(
            solve_content_slots(header, header, Ltr, spec),
            solve_content_slots(header, header, Ltr, spec.normalized())
        );
        let config = PopupMenuConfig {
            width: bad,
            padding: bad,
            row_height: bad,
            max_height: bad,
            anchor_gap: bad,
            row_horizontal_padding: bad,
            leading_slot_spacing: bad,
            status_slot_spacing: bad,
            trailing_inset: bad,
            ..Default::default()
        };
        let row = PopupRowMeasurement {
            leading_extent: bad,
            status_extent: bad,
            trailing_extent: bad,
            closable: false,
        };
        assert_eq!(row.normalized(), PopupRowMeasurement::default());
        assert_eq!(config.normalized(), config.normalized().normalized());
        let request = PopupMenuRequest::new(header, plane, &items);
        assert_eq!(
            request.config(config).solve_with(|_| row),
            request.config(config.normalized()).solve()
        );
        let placement = PopupPlacementRequest {
            width: bad,
            max_height: bad,
            padding: bad,
            min_row_height: bad,
            anchor_gap: bad,
            ..PopupPlacementRequest::new(header, plane, bad)
        };
        assert_eq!(placement.normalized(), placement.normalized().normalized());
        assert_eq!(
            solve_popup_placement(placement),
            solve_popup_placement(placement.normalized())
        );
        let request = TabStripRequest::new(header, &items);
        assert_eq!(request.solve(|_| tab), request.solve(|_| tab.normalized()));
    }
    assert!(HeaderActionSlot::try_new(HeaderActionId::Close, 1., 3).is_some());
}

#[test]
fn intrinsic_width_survives_shrink_and_buffers_survive_reprojection() {
    let mut items = members(8);
    items[2].visible = false;
    let narrow = rect(10., 5., 132., 28.);
    let wide = rect(10., 5., 1450., 28.);
    let measure = |_: &TabMemberInfo| TabMeasurement::new(126.).with_closable(true);
    let mut calls = 0;
    let lone = MeasuredTabStrip::from_measurements(&items[..1], |m| {
        calls += 1;
        measure(m)
    });
    let mut out = lone.reproject(narrow, 0., Ltr);
    lone.reproject_into(wide, 0., Rtl, &mut out);
    assert_eq!(
        out,
        TabStripRequest::new(wide, &items[..1])
            .direction(Rtl)
            .solve(measure)
    );
    assert!(out.tabs[0].full_bounds.width() > narrow.width());
    let actions = HeaderActionSlot::floating_header(20., 20., 20., 20.);
    let req = |h| {
        TabStripRequest::new(h, &items)
            .leading_actions(&actions[..1])
            .trailing_actions(&actions[1..])
    };
    let measured = req(narrow).measure(|m| {
        calls += 1;
        measure(m)
    });
    measured.reproject_into(wide, 0., Ltr, &mut out);
    let ptr = out.tabs.as_ptr();
    let trailing = out.trailing_actions.as_ptr();
    measured.reproject_into(narrow, 0., Rtl, &mut out);
    let hidden = out.hidden_tabs.as_ptr();
    let offset = out.ensure_tab_visible(items[7].key);
    assert!(offset > 0.);
    measured.reproject_into(narrow, offset, Rtl, &mut out);
    assert_eq!(
        out,
        req(narrow)
            .direction(Rtl)
            .scroll_offset(offset)
            .solve(measure)
    );
    assert_eq!(out.hidden_tabs.as_ptr(), hidden);
    measured.reproject_into(wide, 0., Ltr, &mut out);
    assert_eq!(ptr, out.tabs.as_ptr());
    assert_eq!(trailing, out.trailing_actions.as_ptr());
    assert_eq!(calls, 8);
}

#[test]
fn host_clip_preserves_bands_and_degrades_close_to_body() {
    let items = members(3);
    let header = rect(0., 0., 420., 26.);
    let actions = HeaderActionSlot::drawer_header(24., 22.);
    let node = NodeId::const_new::<17>();
    for dir in [Ltr, Rtl] {
        let strip = TabStripRequest::new(header, &items)
            .direction(dir)
            .trailing_actions(&actions)
            .solve(|_| TabMeasurement::new(60.).with_closable(true))
            .with_drop_target(dockspace::MAIN_SURFACE, node);
        let first = &strip.tabs[0];
        let close = first.close_bounds().unwrap();
        let clip = rect(close.x(), close.y(), close.width() * 0.25, close.height());
        let p = clip.center();
        assert_eq!(strip.hit_test(p), Some(TabStripHit::TabClose(first.key)));
        assert_eq!(
            strip.hit_test_clipped(p, clip),
            Some(TabStripHit::TabBody(first.key))
        );
        assert_eq!(strip.hit_test_clipped(close.center(), clip), None);
        assert!(strip.drop_hit_at_clipped(close.center(), clip).is_none());
        let slot = strip.drop_hit_at_clipped(p, clip).unwrap();
        assert_eq!(slot.tabs_node, node);
        assert_eq!(slot.hovered_tab, None);
        let band = strip.trailing_actions[0];
        assert_eq!(
            strip.hit_test_clipped(band.bounds.center(), band.bounds),
            Some(TabStripHit::Action(band.id))
        );
        assert_eq!(
            strip.classify_drop_clipped(band.bounds.center(), band.bounds),
            TabStripDropHit::Blocked
        );
        assert_eq!(
            strip.classify_drop_clipped(band.bounds.center(), clip),
            TabStripDropHit::Outside
        );
        assert!(
            HeaderActionSlot::drawer_fallback_pill(24., 22., &strip)
                .iter()
                .all(|s| s.width.to_bits() == 0)
        );
    }
}

#[test]
fn native_unmounted_interior_and_folded_midpoints_require_resampling() {
    let items = members(4);
    let header = rect(0., 0., 180., 20.);
    for direction in [Ltr, Rtl] {
        let x = |v| if direction == Ltr { v } else { 180. - v };
        let slot = |ordinal: usize, center| {
            let bounds = rect(x(center) - 30., 0., 60., 20.);
            NativeTabSlot {
                key: items[ordinal].key,
                ordinal,
                full_bounds: bounds,
                visible_bounds: bounds,
                closable: false,
                close_bounds: None,
            }
        };
        let input = NativeTabStripInput {
            header,
            viewport: header,
            slots: &[slot(0, 30.), slot(2, 150.)],
            visible_ordinals: &[0, 1, 2],
            member_count: 4,
            direction,
            rendered_direction: None,
            blocked_regions: &[],
        };
        let strip = NativeTabStrip::from_slots(input);
        assert_eq!(
            strip.drop_hit_at(point(x(90.), 10.)),
            TabStripDropHit::Blocked
        );
        assert!(matches!(
            strip.drop_hit_at(point(x(10.), 10.)),
            TabStripDropHit::Gap { index: 0, .. }
        ));
        assert!(matches!(
            strip.drop_hit_at(point(x(170.), 10.)),
            TabStripDropHit::Gap { index: 4, .. }
        ));
        let folded = NativeTabStrip::from_slots(NativeTabStripInput {
            slots: &[slot(0, 30.), slot(1, 150.), slot(2, 90.)],
            ..input
        });
        assert_eq!(
            folded.drop_hit_at(header.center()),
            TabStripDropHit::Blocked
        );
    }
}

#[test]
fn native_ordinals_use_full_midpoints_and_the_true_end_gap() {
    let items = members(7);
    let header = rect(0., 0., 210., 20.);
    let viewport = rect(0., 0., 180., 20.);
    for dir in [Ltr, Rtl] {
        let x = |v| if dir == Ltr { v } else { 180. - v };
        let slots = [1, 3, 5].map(|ordinal| {
            let full = rect(x(30. * ordinal as f64) - 30., 0., 60., 20.);
            NativeTabSlot {
                key: items[ordinal].key,
                ordinal,
                full_bounds: full,
                visible_bounds: full,
                closable: true,
                close_bounds: Some(rect(full.x() + 40., 0., 16., 20.)),
            }
        });
        let blocked = [rect(85., 0., 10., 20.)];
        let input = NativeTabStripInput {
            header,
            viewport,
            slots: &slots,
            visible_ordinals: &[1, 3, 5],
            member_count: 7,
            direction: Ltr,
            rendered_direction: Some(dir),
            blocked_regions: &blocked,
        };
        let strip = NativeTabStrip::from_slots(input);
        for (pos, index) in [(1., 1), (30., 3), (149., 5), (151., 7)] {
            assert!(
                matches!(strip.drop_hit_at(point(x(pos),10.)), TabStripDropHit::Gap {index:i,..} if i==index)
            );
        }
        assert_eq!(strip.gap_x(7), Some(x(180.)));
        assert_eq!(strip.gap_x(8), None);
        for p in [point(190., 10.), blocked[0].center()] {
            assert_eq!(strip.drop_hit_at(p), TabStripDropHit::Blocked);
            assert_eq!(strip.hit_test(p), None);
        }
        assert_eq!(
            strip.drop_hit_at(point(211., 10.)),
            TabStripDropHit::Outside
        );
        let close = slots[0].close_bounds.unwrap();
        let clip = rect(close.x(), 0., 4., 20.);
        assert_eq!(
            strip.hit_test(clip.center()),
            Some(TabStripHit::TabClose(items[1].key))
        );
        assert_eq!(
            strip.hit_test_clipped(clip.center(), clip),
            Some(TabStripHit::TabBody(items[1].key))
        );
        let partial = NativeTabStrip::from_slots(NativeTabStripInput {
            slots: &slots[..1],
            ..input
        });
        assert!(matches!(
            partial.drop_hit_at(point(x(58.), 10.)),
            TabStripDropHit::Gap { index: 3, .. }
        ));
        assert_eq!(partial.gap_x(7), None);
        assert_eq!(
            partial.reveal_intent(5),
            Some(NativeRevealIntent {
                ordinal: 5,
                visible_index: 2
            })
        );
        assert_eq!(partial.reveal_intent(4), None);
        let pending = NativeTabStrip::from_slots(NativeTabStripInput {
            slots: &[],
            ..input
        });
        assert_eq!(
            pending.drop_hit_at(viewport.center()),
            TabStripDropHit::Blocked
        );
        assert_eq!(pending.gap_x(1), None);
    }
}

#[test]
fn auto_scroll_wakes_without_motion_and_stops_at_the_limit() {
    let cfg = AutoScrollConfig {
        edge_extent: 20.,
        points_per_second: 100.,
        ..Default::default()
    };
    let viewport = rect(0., 0., 100., 24.);
    for (dir, p) in [(Ltr, point(90., 10.)), (Rtl, point(10., 10.))] {
        let step = |dt| cfg.step(viewport, p, dir, 0., 60., dt);
        assert_eq!(
            step(Duration::ZERO),
            AutoScrollStep {
                next_offset: 0.,
                next_wake: Some(cfg.wake_interval),
                needs_slot_resample: false
            }
        );
        assert_eq!(
            step(Duration::from_secs(1)),
            AutoScrollStep {
                next_offset: 50.,
                next_wake: Some(cfg.wake_interval),
                needs_slot_resample: true
            }
        );
        assert_eq!(
            step(Duration::MAX),
            AutoScrollStep {
                next_offset: 60.,
                next_wake: None,
                needs_slot_resample: true
            }
        );
    }
}

#[test]
fn native_midpoint_precedes_clipping_and_resampling_never_guesses() {
    let header = rect(0., 0., 120., 24.);
    let items = members(3);
    let bounds = rect(-60., 0., 100., 24.);
    let slot = NativeTabSlot {
        key: items[0].key,
        ordinal: 0,
        full_bounds: bounds,
        visible_bounds: bounds.intersect(header).unwrap(),
        closable: false,
        close_bounds: None,
    };
    let input = NativeTabStripInput {
        header,
        viewport: header,
        slots: &[slot],
        visible_ordinals: &[0, 2],
        member_count: 3,
        direction: Rtl,
        rendered_direction: Some(Ltr),
        blocked_regions: &[],
    };
    let strip = NativeTabStrip::from_slots(input);
    // The point is after the full midpoint (-10) but before the visible midpoint (20).
    let p = point(5., 10.);
    assert_eq!(
        strip.drop_hit_at(p),
        TabStripDropHit::Gap {
            index: 2,
            hovered: Some(items[0].key)
        }
    );
    assert_eq!(strip.gap_x(2), Some(40.));
    let clip = rect(10., 0., 110., 24.);
    assert_eq!(strip.drop_hit_at_clipped(p, clip), TabStripDropHit::Outside);
    assert_eq!(strip.hit_test_clipped(p, clip), None);
    let pending = NativeTabStrip::from_slots(NativeTabStripInput {
        slots: &[],
        ..input
    });
    assert_eq!(pending.hit_test(p), None);
    assert_eq!(pending.drop_hit_at(p), TabStripDropHit::Blocked);
    assert!(
        AutoScrollConfig::default()
            .step(header, header.center(), Ltr, 100., 50., Duration::ZERO)
            .needs_slot_resample
    );
}

#[test]
fn action_presets_keep_the_menu_and_only_repeat_missing_drawer_controls() {
    let actions = HeaderActionSlot::floating_header(20., 20., 20., 20.);
    let header = SolvedHeader::solve(rect(0., 0., 40., 20.), Ltr, 0., 0., &[], &actions);
    assert_eq!(
        header.hidden_actions,
        [HeaderActionId::DockBack, HeaderActionId::PopOut]
    );
    let drawer = HeaderActionSlot::drawer_header(20., 20.);
    let strip = TabStripRequest::new(rect(0., 0., 52., 20.), &members(1))
        .trailing_actions(&drawer)
        .solve(|_| TabMeasurement::new(50.));
    let pill = HeaderActionSlot::drawer_fallback_pill(20., 20., &strip);
    assert_eq!(pill[0].width.to_bits(), 0);
    assert_eq!(pill[1], drawer[1]);
}
