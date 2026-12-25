use dockspace::{
    DockSide, ItemId,
    LayoutDirection::{Ltr, Rtl},
    LogicalPoint, LogicalRect, NodeId, SurfaceId, TabDropSlot, TabKey, TabMemberInfo,
};
use dockspace_chrome::*;

mod popup;
mod presentation;
mod projection;
mod strip;
mod surface;
mod visual;
mod wave6;

fn members(count: u64) -> Vec<TabMemberInfo> {
    (1..=count)
        .map(|id| {
            let item = ItemId::try_from(id).unwrap();
            TabMemberInfo {
                key: TabKey::Item(item),
                item: Some(item),
                visible: true,
                selected: id == 1,
                pinned: false,
                layout_title: None,
            }
        })
        .collect()
}
fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}
fn point(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).unwrap()
}
fn slots(s: &SolvedContentSlots) -> [Option<SolvedSlot>; 4] {
    [s.leading, Some(s.text), s.status, s.trailing]
}
fn assert_slots(s: &SolvedContentSlots, full: LogicalRect, clip: LogicalRect) {
    let all = slots(s);
    for (i, slot) in all.iter().enumerate() {
        let Some(slot) = slot else { continue };
        let layout = slot.layout_bounds;
        assert_eq!(layout, layout.clamp_to(full));
        assert_eq!(slot.visible_bounds, layout.intersect(clip));
        assert_eq!(slot.is_visible(), slot.visible_bounds.is_some());
        assert_eq!(slot.clipped_to(full), slot.visible_bounds);
        for other in all[..i].iter().flatten() {
            assert_eq!(other.layout_bounds.intersect(layout), None);
        }
    }
}
fn assert_mirror(a: &SolvedContentSlots, b: &SolvedContentSlots, axis_sum: f64) {
    let mirror = |r: LogicalRect| rect(axis_sum - r.max().x(), r.y(), r.width(), r.height());
    for (lhs, rhs) in slots(a).into_iter().zip(slots(b)) {
        assert_eq!(
            lhs.map(|s| mirror(s.layout_bounds)),
            rhs.map(|s| s.layout_bounds)
        );
        assert_eq!(
            lhs.and_then(|s| s.visible_bounds.map(mirror)),
            rhs.and_then(|s| s.visible_bounds)
        );
    }
}

#[test]
fn header_actions_respect_content_priority_and_direction() {
    use HeaderActionId::{Close, TabList};
    let leading = [HeaderActionSlot::new(TabList, 16.0, 1)];
    let trailing = [HeaderActionSlot::new(Close, 20.0, 2)];
    for dir in [Ltr, Rtl] {
        let solve = |width| {
            SolvedHeader::solve(
                rect(10.0, 4.0, width, 24.0),
                dir,
                2.0,
                30.0,
                &leading,
                &trailing,
            )
        };
        let header = solve(80.0);
        let x = if dir == Ltr { 28.0 } else { 32.0 };
        assert_eq!(header.content_bounds, rect(x, 4.0, 40.0, 24.0));
        assert_eq!(header.hit_test(header.content_bounds.center()), None);
        let spec = ContentSlotSpec::default().with_leading(12.0, 2.0);
        assert_eq!(
            header.content_slots(header.bounds, spec),
            solve_content_slots(header.content_bounds, header.bounds, dir, spec)
        );
        for id in [Close, TabList] {
            let action = header.action_bounds(id).unwrap();
            let clip = rect(action.x(), action.y(), 5.0, 10.0);
            assert_eq!(header.visible_action_bounds(id, clip), Some(clip));
            assert_eq!(header.hit_test(action.center()), Some(id));
        }
        assert_eq!(solve(52.0).hidden_actions, [TabList]);
        assert_eq!(solve(51.0).hidden_actions, [Close, TabList]);
    }
}

#[test]
fn short_edge_strips_reserve_sixteen_points_for_expansion() {
    for side in [DockSide::Top, DockSide::Left] {
        for dir in [Ltr, Rtl] {
            for (length, show_mode) in [(30.0, false), (45.9, false), (46.0, true)] {
                let bounds = if side == DockSide::Top {
                    rect(0.0, 0.0, length, 24.0)
                } else {
                    rect(0.0, 0.0, 24.0, length)
                };
                let strip = SolvedEdgeStrip::solve(bounds, side, dir, true, 26.0, 4.0);
                assert_eq!(strip.mode_bounds.is_some(), show_mode);
                let expand = strip.expand_bounds;
                let extent = expand.axis_extent(side.axis().cross());
                assert!((extent - if show_mode { 16.0 } else { length }).abs() < 1e-12);
                assert_eq!(strip.hit_test(expand.center()), Some(EdgeStripHit::Expand));
            }
        }
    }
}

#[test]
fn edge_toggle_is_trailing_or_bottom_and_never_steals_the_gap() {
    for side in [
        DockSide::Top,
        DockSide::Bottom,
        DockSide::Left,
        DockSide::Right,
    ] {
        for dir in [Ltr, Rtl] {
            let bounds = rect(5.0, 10.0, 80.0, 60.0);
            let solve =
                |allow, extent| SolvedEdgeStrip::solve(bounds, side, dir, allow, extent, 3.0);
            for off in [
                solve(false, 15.0),
                solve(true, 0.0),
                solve(true, 90.0),
                solve(true, f64::NAN),
            ] {
                assert_eq!(off.mode_bounds, None);
                assert_eq!(off.expand_bounds, bounds);
            }
            let edge = solve(true, 15.0);
            let (mode, gap) = match (side, dir) {
                (DockSide::Left | DockSide::Right, _) => {
                    (rect(5.0, 55.0, 80.0, 15.0), point(20.0, 54.0))
                }
                (_, Ltr) => (rect(70.0, 10.0, 15.0, 60.0), point(69.0, 12.0)),
                (_, Rtl) => (rect(5.0, 10.0, 15.0, 60.0), point(21.0, 12.0)),
            };
            assert_eq!(edge.mode_bounds, Some(mode));
            assert_eq!(mode.intersect(edge.content_bounds), None);
            assert_eq!(edge.content_bounds, edge.expand_bounds);
            assert_eq!(edge.hit_test(mode.center()), Some(EdgeStripHit::ModeToggle));
            assert_eq!(
                edge.hit_test(edge.expand_bounds.center()),
                Some(EdgeStripHit::Expand)
            );
            assert_eq!(edge.hit_test(gap), None);
        }
    }
}
