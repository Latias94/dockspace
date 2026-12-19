//! Contracts for workspace identity, close preflight, static measurements and persistence.
mod lookup;
mod measurements;
mod transactions;
#[cfg(feature = "serde")]
mod weights;

use dockspace::*;
use std::time::Duration;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const S: SurfaceId = MAIN_SURFACE;
const LTR: LayoutDirection = LayoutDirection::Ltr;

fn rect() -> LogicalRect {
    LogicalRect::new(0., 0., 1000., 600.).unwrap()
}

fn point(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).unwrap()
}

fn two_stacks() -> Dockspace {
    let node = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([A, B]), DockNode::tabs([C, D])],
    )
    .unwrap();
    Dockspace::from_layout(DockLayout::single(node), DockPolicy::default()).unwrap()
}

fn sample(ds: &Dockspace) -> DragUpdate {
    let mut u = DragUpdate::local(S, point(600., 12.), rect(), LTR, Duration::ZERO);
    u.tab_slot = Some(TabDropSlot {
        surface: S,
        tabs_node: ds.item_location(C).unwrap().node,
        index: 1,
        hovered_tab: Some(D.into()),
    });
    u
}

struct WideLeft;

impl LayoutMetrics for WideLeft {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        if item == A || item == B {
            PaneSizing::builder().min_width(760.).build().unwrap()
        } else {
            PaneSizing::default()
        }
    }
}

fn shift(ds: &mut Dockspace, u: &DragUpdate) {
    let pos = u.local_pos.unwrap();
    let target = u.tab_slot.unwrap().tabs_node;
    let left = ds.item_location(A).unwrap().node;
    let new_frame = ds.solve_frame(S, rect(), LTR, &WideLeft).unwrap();
    let overlay = new_frame.overlay.as_ref().unwrap();
    assert!(!overlay.drop_allowed);
    assert!(overlay.tab_gap.is_none());
    assert!(overlay.hovered_tab_dwell.is_none());
    let right_header = new_frame.tabs(target).unwrap().header_bounds.unwrap();
    assert!(!right_header.contains(pos));
    assert!(
        new_frame
            .tabs(left)
            .unwrap()
            .header_bounds
            .unwrap()
            .contains(pos)
    );
}

fn initial(ds: &mut Dockspace) -> DragUpdate {
    let u = sample(ds);
    let old = ds.solve_frame(S, rect(), LTR, &DefaultMetrics).unwrap();
    let right_header = old
        .tabs(u.tab_slot.unwrap().tabs_node)
        .unwrap()
        .header_bounds
        .unwrap();
    assert!(right_header.contains(u.local_pos.unwrap()));
    u
}

#[test]
fn external_dwell_after_reflow() {
    let mut ds = two_stacks();
    let u = initial(&mut ds);
    let accepted = ds.update_external_drag_sample(&u, &DefaultMetrics).unwrap();
    assert_eq!(
        accepted.target.unwrap().node,
        Some(ds.item_location(C).unwrap().node)
    );
    let deadline = accepted.next_timer.unwrap();
    shift(&mut ds, &u);
    let fired = ds.poll_timers(deadline);
    assert!(
        !fired,
        "dwell fired over the other stack without a new sample"
    );
}

#[test]
fn external_drop_after_reflow() {
    let mut ds = two_stacks();
    let u = initial(&mut ds);
    assert!(
        ds.update_external_drag_sample(&u, &DefaultMetrics)
            .unwrap()
            .target
            .is_some()
    );
    shift(&mut ds, &u);
    assert!(
        ds.clear_external_drag().is_none(),
        "stale right header accepted"
    );
}

#[test]
fn internal_drop_after_reflow() {
    let mut ds = two_stacks();
    let u = initial(&mut ds);
    let before = ds.to_layout();
    let left = ds.item_location(A).unwrap().node;
    ds.begin_drag(
        DragSource::Tab {
            tabs: left,
            key: B.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    assert!(matches!(
        ds.update_drag(&u, &DefaultMetrics).unwrap().target,
        Some(DragTarget::TabGap { .. })
    ));
    shift(&mut ds, &u);
    let outcome = ds.commit_drag().unwrap();
    assert_eq!(outcome, DragCommitOutcome::NoOp);
    assert_eq!(before, ds.to_layout());
}

fn drawer() -> Dockspace {
    let edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C, D])),
        150.,
    )
    .with_limits(40., None)
    .with_collapsed_strip(0.)
    .with_open(true);
    let surface = DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A, B])))
        .with_edge_dock(edge);
    Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap()
}

fn preview(ds: &mut Dockspace) {
    ds.begin_edge_dock_resize(
        S,
        DockSide::Left,
        point(150., 100.),
        rect(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    ds.update_resize(point(-120., 100.), &DefaultMetrics)
        .unwrap();
    assert!(!ds.is_edge_dock_open(S, DockSide::Left));
}

#[test]
fn toggle_over_preview_does_not_dirty_unchanged_document() {
    let mut ds = drawer();
    let before = ds.to_layout();
    let revision = ds.revision();
    preview(&mut ds);
    let open = ds.toggle_edge_dock(S, DockSide::Left).unwrap();
    assert!(open);
    assert!(ds.is_edge_dock_open(S, DockSide::Left));
    assert!(!ds.is_resizing());
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.revision(), revision);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);

    assert!(!ds.toggle_edge_dock(S, DockSide::Left).unwrap());
    assert_eq!(ds.durable_version(), revision.durable + 1);
    assert_eq!(
        ds.drain_events(),
        [
            DockEvent::EdgeDockToggled {
                surface: S,
                side: DockSide::Left,
                open: false
            },
            DockEvent::LayoutChanged {
                version: revision.version + 1
            },
        ]
    );
}

#[test]
fn failed_activation_preserves_drawer_preview() {
    let mut ds = drawer();
    ds.set_item_visibility(D, false).unwrap();
    preview(&mut ds);
    let unknown = ItemId::const_new::<99>();
    assert_eq!(
        ds.activate_item(unknown),
        Err(DockError::UnknownItem(unknown))
    );
    assert!(ds.is_resizing());
    assert_eq!(ds.activate_item(D), Err(DockError::ItemHidden(D)));
    assert!(
        ds.is_resizing(),
        "rejected activation cancelled the live drag"
    );
    assert!(!ds.is_edge_dock_open(S, DockSide::Left));
}

#[test]
fn control_no_reflow_keeps_drop() {
    let mut ds = two_stacks();
    let u = initial(&mut ds);
    let target = ds
        .update_external_drag_sample(&u, &DefaultMetrics)
        .unwrap()
        .target;
    assert!(target.is_some());
    ds.solve_frame(S, rect(), LTR, &DefaultMetrics).unwrap();
    assert_eq!(ds.clear_external_drag(), target);
}

#[test]
fn control_reset_layout_stales_token() {
    let mut ds = two_stacks();
    ds.policy_mut().close = ClosePolicy::Confirm;
    let CloseOutcome::Pending(old) = ds.request_close(CloseScope::Item(B)).unwrap() else {
        panic!()
    };
    ds.reset_layout(ds.to_layout()).unwrap();
    let CloseOutcome::Pending(new) = ds.request_close(CloseScope::Item(A)).unwrap() else {
        panic!()
    };
    assert_ne!(old.pending_items[0].token, new.pending_items[0].token);
    assert_eq!(
        ds.resolve_close(old.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Stale
    );
}
