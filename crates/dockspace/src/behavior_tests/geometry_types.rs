use dockspace::geometry::LogicalRect;
use dockspace::ids::NodeId;
use slotmap::SlotMap;

#[test]
fn runtime_node_ids_are_generational() {
    let mut nodes = SlotMap::<NodeId, &'static str>::with_key();
    let first = nodes.insert("first");
    assert_eq!(nodes.remove(first), Some("first"));
    let replacement = nodes.insert("replacement");

    assert_ne!(first, replacement);
    assert_eq!(nodes.get(first), None);
    assert_eq!(nodes.get(replacement), Some(&"replacement"));
}

#[test]
fn top_insets_preserve_original_edges_and_collapse_saturated_content() {
    for bounds in [
        LogicalRect::new(
            1.0,
            2.750_926_195_972_654,
            29.902_886_560_697_773,
            9.238_274_954_240_115,
        )
        .unwrap(),
        LogicalRect::new(-20.5, -10.5, 30.0, 32.25).unwrap(),
        LogicalRect::new(1.0e16, 1.0e16, 12.0, 20.0).unwrap(),
        LogicalRect::new(1.25, 2.5, 0.0, 0.0).unwrap(),
    ] {
        assert_eq!(bounds.inset_top(0.0).unwrap(), bounds);
        for inset in [bounds.height(), bounds.height() + 1.0, f64::MAX] {
            let content = bounds.inset_top(inset).unwrap();
            assert_eq!(content.max(), bounds.max());
            assert_eq!(content.x(), bounds.x());
            assert_eq!(content.y(), bounds.max().y());
            assert_eq!(content.height(), 0.0);
        }
        let partial = bounds.inset_top(bounds.height() * 0.5).unwrap();
        assert_eq!(partial.max(), bounds.max());
        assert_eq!(partial.width(), bounds.width());
        assert!(partial.y() >= bounds.y() && partial.y() <= bounds.max().y());
        for invalid in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(bounds.inset_top(invalid).is_err());
        }
    }
}
