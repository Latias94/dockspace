#![forbid(unsafe_code)]

use dockspace::*;
use std::ops::ControlFlow;

#[test]
fn preflight_and_visitors_do_not_allocate() {
    let item = ItemId::const_new::<1>();
    let edge = RootId::const_new::<2>();
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::pane(ItemId::const_new::<5000>())),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(
                edge,
                DockNode::tabs((1..=4096).map(|n| ItemId::try_new(n).unwrap())),
            ),
        ),
    ])
    .unwrap();
    let ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let node = ds.item_location(item).unwrap().node;
    let measured = allocation_counter::measure(|| {
        ds.can_close_item(item).unwrap();
        for scope in [
            CloseScope::Item(item),
            CloseScope::Node(node),
            CloseScope::Root(edge),
            CloseScope::Surface(pop),
        ] {
            ds.can_close_scope(scope).unwrap();
            let mut count = 0;
            assert!(
                ds.visit_scope_items(scope, |_| {
                    count += 1;
                    ControlFlow::<()>::Continue(())
                })
                .unwrap()
                .is_continue()
            );
            assert_eq!(
                count,
                if matches!(scope, CloseScope::Item(_)) {
                    1
                } else {
                    4096
                }
            );
            assert_eq!(
                ds.visit_scope_items(scope, ControlFlow::Break).unwrap(),
                ControlFlow::Break(item)
            );
        }
        assert!(
            ds.can_close_scope(CloseScope::Surface(MAIN_SURFACE))
                .is_err()
        );
        assert!(ds.can_close_scope(CloseScope::Root(MAIN_ROOT)).is_err());
    });
    assert_eq!(measured.count_total, 0);
}
