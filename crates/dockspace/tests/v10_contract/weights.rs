use super::*;

#[test]
fn round_trip_hidden_weight_100_times() {
    let row = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(A), 1.),
            (DockNode::pane(B), 1.),
            (DockNode::pane(C), 1_999_998.),
        ],
    )
    .unwrap();
    let e = ItemId::const_new::<5>();
    let second =
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(D), DockNode::pane(e)]).unwrap();
    let decl = DockNode::equal_split(Axis::Vertical, [row, second]).unwrap();
    let mut ds = Dockspace::from_layout(
        DockLayout::single(decl).with_hidden_items([C]),
        DockPolicy::default(),
    )
    .unwrap();
    let solve = |ds: &Dockspace| ds.solve(S, rect(), LTR, &DefaultMetrics).unwrap();
    let j = solve(&ds).main.unwrap().junctions.remove(0);
    let p = j.hit_bounds.center();
    ds.begin_junction_resize(S, j.id, p, rect(), LTR, &DefaultMetrics)
        .unwrap();
    ds.update_resize(point(p.x() + 90., p.y()), &DefaultMetrics)
        .unwrap();
    ds.commit_resize().unwrap();
    let arms = |ds: &Dockspace| {
        solve(ds)
            .all_splitters()
            .filter(|s| s.axis == Axis::Horizontal)
            .map(|s| s.draw_bounds.center().x())
            .collect::<Vec<_>>()
    };
    let before = arms(&ds);
    assert_eq!(before.len(), 2);
    assert!((before[0] - before[1]).abs() < 0.01);
    let memory = Dockspace::from_layout(ds.to_layout(), DockPolicy::default()).unwrap();
    assert!((arms(&memory)[0] - before[0]).abs() < 0.01);
    let mut keys = ItemKeyMap::new();
    for id in [A, B, C, D, e] {
        keys.bind(id, format!("item-{}", id.get())).unwrap();
    }
    let json = ds.save_document(&keys, None).unwrap().to_json().unwrap();
    for _ in 0..100 {
        ds.load_document(DockDocument::from_json(&json).unwrap(), &mut keys, |_| true)
            .unwrap();
        assert_eq!(
            ds.save_document(&keys, None).unwrap().to_json().unwrap(),
            json
        );
        let after = arms(&ds);
        assert_eq!(after.len(), 2);
        assert!(after.iter().zip(&before).all(|(x, y)| (x - y).abs() < 0.01));
        assert_eq!(solve(&ds).main.unwrap().junctions.len(), 1);
    }
}

fn split(weights: &[f64]) -> DockNode {
    DockNode::split(
        Axis::Horizontal,
        weights
            .iter()
            .enumerate()
            .map(|(i, &w)| (DockNode::pane(ItemId::try_new(i as u64 + 1).unwrap()), w)),
    )
    .unwrap()
}

fn save_cycles(layout: DockLayout, check: impl Fn(&Dockspace)) -> serde_json::Value {
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut keys = ItemKeyMap::new();
    for item in ds.all_items() {
        keys.bind(item, item.to_string()).unwrap();
    }
    check(&ds);
    let first = ds.save_document(&keys, None).unwrap().to_json().unwrap();
    let mut json = first.clone();
    for cycle in 1..=100 {
        ds.load_document(DockDocument::from_json(&json).unwrap(), &mut keys, |_| true)
            .unwrap();
        json = ds.save_document(&keys, None).unwrap().to_json().unwrap();
        assert_eq!(json, first, "cycle {cycle}");
        check(&ds);
    }
    serde_json::from_str(&json).unwrap()
}

#[test]
fn split_and_both_grid_axes_are_byte_stable() {
    let ratios = [6., 457., 212.];
    let precise = [0.050_000_49, 0.049_999_51, 0.9];
    let three = std::num::NonZeroUsize::new(3).unwrap();
    for (rows, cols) in [(ratios, precise), (precise, ratios)] {
        let expected = rows.map(|w| w / rows.iter().sum::<f64>());
        let split_doc = save_cycles(DockLayout::single(split(&rows)), |_| {});
        assert_eq!(
            split_doc["nodes"][0]["weights"],
            serde_json::json!(expected)
        );
        let grid = DockNode::grid_with_weights(
            GridShape::Fixed {
                rows: three,
                columns: three,
            },
            rows,
            cols,
            (1..=9).map(|i| DockNode::pane(ItemId::try_new(i).unwrap())),
        )
        .unwrap();
        let grid_doc = save_cycles(DockLayout::single(grid), |_| {});
        let node = &grid_doc["nodes"][0];
        assert_eq!(node["row_weights"], serde_json::json!(expected));
        assert_eq!(
            node["col_weights"],
            serde_json::json!(cols.map(|w| w / cols.iter().sum::<f64>()))
        );
    }
}

#[test]
fn tiny_and_nonuniform_tracks_keep_positive_precise_shares() {
    for (weights, expected) in [
        ([0.500_000_4, 0.499_999_6], [0.500_000_4, 0.499_999_6]),
        (
            [0.500_000_000_1, 0.499_999_999_9],
            [0.500_000_000_1, 0.499_999_999_9],
        ),
        ([1., 1e-19], [1., 1e-19]),
        ([f64::from_bits(1), f64::MAX], [0.000_001, 0.999_999]),
    ] {
        let layout = DockLayout::single(split(&weights));
        let doc = save_cycles(layout, |_| {});
        assert_eq!(doc["nodes"][0]["weights"], serde_json::json!(expected));
    }
}

#[test]
fn almost_equal_visible_ratios_preserve_junctions_across_viewports() {
    let row = split(&[0.050_000_49, 0.049_999_51, 0.9]);
    let second = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(D), 0.500_004_9),
            (DockNode::pane(ItemId::const_new::<5>()), 0.499_995_1),
        ],
    )
    .unwrap();
    let rows = DockNode::equal_split(Axis::Vertical, [row, second]).unwrap();
    let layout = DockLayout::single(rows).with_hidden_items([C]);
    save_cycles(layout, |ds| {
        for width in [800., 1920., 5000.] {
            let bounds = LogicalRect::new(0., 0., width, 900.).unwrap();
            let frame = ds.solve(S, bounds, LTR, &DefaultMetrics).unwrap();
            let arms: Vec<_> = frame
                .all_splitters()
                .filter(|s| s.axis == Axis::Horizontal)
                .map(|s| s.draw_bounds.center().x())
                .collect();
            assert_eq!(arms.len(), 2);
            assert!((arms[0] - arms[1]).abs() < 0.01, "{arms:?}");
            assert_eq!(frame.main.unwrap().junctions.len(), 1);
        }
    });
}
