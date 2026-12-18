use super::*;

#[test]
fn narrow_rows_keep_ordinals_clips_and_close_priority() {
    let mut items = members(5);
    items[1].visible = false;
    let anchor = rect(100.0, 10.0, 20.0, 20.0);
    let plane = rect(0.0, 0.0, 220.0, 240.0);
    for width in [47.0, 48.0, 50.0, 54.0, 55.0, 140.0] {
        let config = PopupMenuConfig {
            width,
            row_height: 24.0,
            max_height: 44.0,
            padding: 0.0,
            ..PopupMenuConfig::default()
        };
        let solve = |direction| {
            let menu = PopupMenuRequest::new(anchor, plane, &items)
                .config(config)
                .direction(direction)
                .scroll_offset(8.0)
                .solve_with(|m| PopupRowMeasurement {
                    leading_extent: 16.0,
                    status_extent: 8.0,
                    trailing_extent: 18.0,
                    closable: m.selected,
                });
            assert_eq!(menu.rows.len(), 4);
            assert_eq!(menu.visible_rows().count(), 3);
            assert_eq!(menu.row(items[1].key), None);
            assert_eq!(menu.hit_test(anchor.center()), None);
            for (index, ordinal) in [0, 2, 3, 4].into_iter().enumerate() {
                let row = menu.row(items[ordinal].key).unwrap();
                assert_eq!((row.row_index, row.member_ordinal), (index, ordinal));
                assert_slots(&row.slots, row.bounds, menu.viewport);
                assert_eq!(
                    row.close_slot(),
                    row.slots.trailing.filter(|_| row.selected)
                );
                let Some(visible) = row.visible_bounds else {
                    assert_eq!(row.close_bounds(), None);
                    continue;
                };
                let button = row.slots.trailing.unwrap().visible_bounds.unwrap();
                let expected = if row.closable {
                    PopupMenuHit::RowClose(row.key)
                } else {
                    PopupMenuHit::RowBody(row.key)
                };
                assert_eq!(menu.hit_test(button.center()), Some(expected));
                let x = if direction == Ltr {
                    visible.x() + 1.0
                } else {
                    visible.max().x() - 1.0
                };
                assert_eq!(
                    menu.hit_test(point(x, visible.center().y())),
                    Some(PopupMenuHit::RowBody(row.key))
                );
            }
            menu
        };
        let (ltr, rtl) = (solve(Ltr), solve(Rtl));
        for (a, b) in ltr.rows.iter().zip(&rtl.rows) {
            assert_mirror(&a.slots, &b.slots, 220.0);
        }
    }
}

#[test]
fn revealing_a_row_in_a_short_plane_never_oscillates() {
    let items = members(3);
    let anchor = rect(0.0, 0.0, 12.0, 4.0);
    let plane = rect(0.0, 4.0, 80.0, 9.0);
    let solve = |offset| {
        PopupMenuRequest::new(anchor, plane, &items)
            .scroll_offset(offset)
            .config(PopupMenuConfig {
                row_height: 24.0,
                ..PopupMenuConfig::default()
            })
            .solve()
    };
    for (current, expected) in [(0.0, 24.0), (30.0, 30.0), (63.0, 39.0)] {
        let key = items[1].key;
        let next = solve(current).ensure_row_visible(key);
        assert_eq!([next, solve(next).ensure_row_visible(key)], [expected; 2]);
        assert_eq!(solve(next).visible_rows().count(), 1);
    }
}

#[test]
fn placement_spends_gap_before_row_space_and_avoids_the_anchor() {
    let base = PopupPlacementRequest {
        anchor: rect(100.0, 40.0, 20.0, 10.0),
        popup_plane: rect(0.0, 0.0, 220.0, 100.0),
        content_height: 30.0,
        width: 70.0,
        max_height: 120.0,
        padding: 0.0,
        min_row_height: 12.0,
        anchor_gap: 8.0,
        direction: Ltr,
        horizontal_align: PopupHorizontalAlign::Trailing,
    };
    for (direction, horizontal_align, x) in [
        (Ltr, PopupHorizontalAlign::Leading, 100.0),
        (Ltr, PopupHorizontalAlign::Trailing, 50.0),
        (Rtl, PopupHorizontalAlign::Leading, 50.0),
        (Rtl, PopupHorizontalAlign::Trailing, 100.0),
    ] {
        for (content_height, y, h) in [
            (30.0, 58.0, 30.0),
            (48.0, 52.0, 48.0),
            (50.0, 50.0, 50.0),
            (87.0, 50.0, 50.0),
        ] {
            let p = solve_popup_placement(PopupPlacementRequest {
                direction,
                horizontal_align,
                content_height,
                ..base
            });
            assert_eq!(p.bounds, rect(x, y, 70.0, h));
            assert_eq!(p.bounds.intersect(base.anchor), None);
            assert_eq!(
                p.max_scroll_offset.to_bits(),
                (content_height - h).to_bits()
            );
        }
    }
    let above = solve_popup_placement(PopupPlacementRequest {
        anchor: rect(100.0, 60.0, 20.0, 10.0),
        ..base
    });
    assert_eq!(above.bounds, rect(50.0, 22.0, 70.0, 30.0));
    let tight = solve_popup_placement(PopupPlacementRequest {
        anchor: rect(100.0, 10.0, 20.0, 78.0),
        ..base
    });
    assert_eq!(tight.bounds, rect(50.0, 88.0, 70.0, 12.0));
}
