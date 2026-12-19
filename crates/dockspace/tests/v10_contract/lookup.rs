use super::*;
use std::ops::ControlFlow;

fn id(n: u64) -> ItemId {
    ItemId::try_from(n).unwrap()
}

fn compare(ds: &Dockspace) {
    for raw in 1..=32 {
        let item = id(raw);
        let result = ds.close_scope_items(CloseScope::Item(item));
        assert_eq!(
            ds.can_close_item(item),
            result.as_ref().map(|_| ()).map_err(Clone::clone)
        );
        match ds.item_location(item) {
            Some(_) => assert_eq!(result.unwrap(), [item]),
            None => assert!(matches!(result, Err(DockError::UnknownItem(i)) if i == item)),
        }
    }
}

#[test]
fn scope_membership_survives_hidden_close_readd_reset_and_pop_out() {
    let layout = DockLayout::single(DockNode::central_tabs((1..=24).map(id)));
    let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
    compare(&ds);
    for index in 2..=24 {
        let item = id(index);
        ds.set_item_visibility(item, false).unwrap();
        assert!(!ds.is_item_open(item));
        compare(&ds);
        ds.set_item_visibility(item, true).unwrap();
        compare(&ds);
        assert!(ds.renew_item_instance(item));
        compare(&ds);
        assert!(matches!(
            ds.request_close(CloseScope::Item(item)).unwrap(),
            CloseOutcome::Closed { .. }
        ));
        assert!(ds.item_location(item).is_none());
        compare(&ds);
        let tabs = ds.item_location(id(1)).unwrap().node;
        ds.add_item(item, tabs, DropZone::Center, None).unwrap();
        compare(&ds);
        let pop = ds
            .pop_out(
                DragSource::Tab {
                    tabs,
                    key: item.into(),
                },
                None,
                None,
            )
            .unwrap();
        compare(&ds);
        ds.dock_back(pop, tabs, DropZone::Center).unwrap();
        compare(&ds);
        ds.reset_layout(ds.to_layout()).unwrap();
        compare(&ds);
    }
    ds.remove_items((2..=24).map(id)).unwrap();
    compare(&ds);
    ds.reset_layout(layout).unwrap();
    compare(&ds);
}

#[test]
fn traversal_stops_on_first_item_and_includes_hidden_members() {
    let mut ds = drawer();
    ds.set_item_visibility(D, false).unwrap();
    let node = ds.item_location(C).unwrap().node;
    for scope in [
        CloseScope::Item(D),
        CloseScope::Node(node),
        CloseScope::Root(RootId::const_new::<4>()),
        CloseScope::Surface(S),
    ] {
        let expected = ds.close_scope_items(scope).unwrap();
        assert!(expected.contains(&D));
        let mut visited = 0;
        assert_eq!(
            ds.visit_scope_items(scope, |item| {
                visited += 1;
                ControlFlow::Break(item)
            }),
            Ok(ControlFlow::Break(expected[0]))
        );
        assert_eq!(visited, 1);
    }
    assert!(ds.can_close_scope(CloseScope::Node(node)).is_ok());
    ds.policy_mut().item_rules.insert(
        D,
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    );
    assert!(ds.can_close_scope(CloseScope::Node(node)).is_err());
    ds.policy_mut().locked = true;
    assert!(ds.can_close_item(A).is_err());
    assert!(
        ds.solve(S, rect(), LTR, &DefaultMetrics)
            .unwrap()
            .all_tabs()
            .all(|tabs| !tabs.can_close_active)
    );
}
