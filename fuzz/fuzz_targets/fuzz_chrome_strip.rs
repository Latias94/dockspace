#![no_main]
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use arbitrary::Arbitrary;
use dockspace::{ItemId, LayoutDirection, LogicalPoint, LogicalRect, TabKey, TabMemberInfo};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripConfig, TabStripHit};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Input {
    header: (i16, i16, u16, u8),
    plane: (i16, i16, u16, u16),
    anchor: (i16, i16, u16, u16),
    row_height: u8,
    popup_width: u16,
    popup_height: u16,
    padding: u8,
    offset: f64,
    rtl: bool,
    pinned_prefix: u8,
    tabs: Vec<(u16, bool, bool, bool)>,
}

fn assert_inside(inner: LogicalRect, outer: LogicalRect) {
    let eps = 1e-6;
    assert!(inner.x() >= outer.x() - eps && inner.y() >= outer.y() - eps);
    assert!(inner.max().x() <= outer.max().x() + eps && inner.max().y() <= outer.max().y() + eps);
    assert!(inner.width().is_finite() && inner.height().is_finite());
}

fuzz_target!(|input: Input| {
    let (x, y, w, h) = input.header;
    let header = LogicalRect::new(
        f64::from(x),
        f64::from(y),
        f64::from(w % 1600),
        f64::from(h % 100),
    )
    .unwrap();
    let direction = if input.rtl {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    };
    let specs: Vec<_> = input.tabs.into_iter().take(40).collect();
    let pinned_prefix = usize::from(input.pinned_prefix).min(specs.len());
    let mut selected_assigned = false;
    let members: Vec<_> = specs
        .iter()
        .enumerate()
        .map(|(index, (_, visible, _, select))| {
            let item = ItemId::try_from(index as u64 + 1).unwrap();
            let selected = *visible && *select && !selected_assigned;
            selected_assigned |= selected;
            TabMemberInfo {
                key: TabKey::Item(item),
                item: Some(item),
                layout_title: None,
                visible: *visible,
                selected,
                pinned: index < pinned_prefix,
            }
        })
        .collect();
    let solve = |offset| {
        SolvedTabStrip::solve(
            header,
            &members,
            offset,
            direction,
            TabStripConfig::default(),
            |member| specs[(member.item.unwrap().get() - 1) as usize].2,
            |member| f64::from(specs[(member.item.unwrap().get() - 1) as usize].0 % 500),
        )
    };
    let strip = solve(input.offset);
    assert!(
        strip.scroll_offset.is_finite()
            && (0.0..=strip.max_scroll_offset).contains(&strip.scroll_offset)
    );
    assert_inside(strip.viewport, header);
    let expected: BTreeSet<_> = members
        .iter()
        .filter(|member| member.visible)
        .map(|member| member.key)
        .collect();
    let actual: BTreeSet<_> = strip
        .tabs
        .iter()
        .map(|tab| tab.key)
        .chain(strip.hidden_tabs.iter().copied())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(strip.tabs.len() + strip.hidden_tabs.len(), expected.len());
    for tab in &strip.tabs {
        assert_eq!(members[tab.ordinal].key, tab.key);
        assert_inside(tab.visible_bounds, strip.viewport);
        assert_inside(tab.text_bounds(), tab.visible_bounds);
        if tab.pinned {
            assert!(tab.close_bounds().is_none());
        }
        if let Some(close) = tab.close_bounds() {
            assert_inside(close, tab.visible_bounds);
            assert_eq!(
                strip.hit_test(close.center()),
                Some(TabStripHit::TabClose(tab.key))
            );
        }
    }
    for (bounds, hit) in [
        (strip.scroll_backward, TabStripHit::ScrollBackward),
        (strip.scroll_forward, TabStripHit::ScrollForward),
        (strip.overflow_menu, TabStripHit::OverflowMenu),
    ] {
        if let Some(bounds) = bounds {
            assert_inside(bounds, header);
            if bounds.width() > 0.0 && bounds.height() > 0.0 {
                assert_eq!(strip.hit_test(bounds.center()), Some(hit));
            }
        }
    }
    let mut previous = 0;
    for i in 0..=16 {
        let fraction = if input.rtl {
            1.0 - f64::from(i) / 16.0
        } else {
            f64::from(i) / 16.0
        };
        let point =
            LogicalPoint::new(header.x() + header.width() * fraction, header.center().y()).unwrap();
        let index = strip.drop_index_at(point);
        assert!(index >= previous && index <= members.len());
        previous = index;
        let _ = strip.hit_test(point);
    }
    if strip.viewport.width() > 0.0 && strip.viewport.height() > 0.0 {
        for member in members.iter().filter(|member| member.visible) {
            let offset = strip.ensure_tab_visible(member.key);
            assert!((0.0..=strip.max_scroll_offset).contains(&offset));
            let scrolled = solve(offset);
            assert!(scrolled.tabs.iter().any(|tab| tab.key == member.key));
        }
    }
    let (x, y, w, h) = input.plane;
    let plane = LogicalRect::new(
        f64::from(x) + 0.25,
        f64::from(y) - 0.5,
        f64::from(w % 1600),
        f64::from(h % 1200),
    )
    .unwrap();
    let (x, y, w, h) = input.anchor;
    let anchor = LogicalRect::new(
        f64::from(x),
        f64::from(y),
        f64::from(w % 1600),
        f64::from(h % 1200),
    )
    .unwrap();
    let popup = SolvedPopupMenu::solve_in_direction(
        anchor,
        plane,
        &members,
        f64::from(input.row_height),
        f64::from(input.popup_width),
        f64::from(input.popup_height),
        f64::from(input.padding),
        input.offset,
        direction,
    );
    assert_inside(popup.bounds, plane);
    assert_inside(popup.viewport, popup.bounds);
    assert!((0.0..=popup.max_scroll_offset).contains(&popup.scroll_offset));
    assert_eq!(
        popup
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<BTreeSet<_>>(),
        expected
    );
    for row in &popup.rows {
        if let Some(visible) = row.visible_bounds {
            assert_inside(visible, popup.viewport);
            assert_inside(visible, row.bounds);
        }
    }
});
