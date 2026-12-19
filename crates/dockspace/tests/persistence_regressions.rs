#![cfg(feature = "serde")]

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use dockspace::{
    Axis, DefaultMetrics, DockDocument, DockEffect, DockEvent, DockLayout, DockNode, DockPolicy,
    DockRoot, DockSide, Dockspace, EdgeDockPolicy, EdgeDockSpec, ExternalKey, GridShape, ItemId,
    ItemKeyMap, LayoutDirection, LogicalRect, MAIN_SURFACE, RestoreReport, RootId, TabDecl, TabKey,
    UnknownKeyPolicy,
};
use serde_json::json;

const EDITOR: ItemId = ItemId::const_new::<1>();
const OUTLINE: ItemId = ItemId::const_new::<2>();
const INSPECTOR: ItemId = ItemId::const_new::<3>();
const TERMINAL: ItemId = ItemId::const_new::<4>();
const OUTLINE_KEY: &str = "plugin/outline";
const INSPECTOR_KEY: &str = "plugin/inspector";
const WEIGHT_SCALES: [f64; 4] = [1.0, 1e-200, f64::from_bits(1), f64::MAX / 4.0];

fn saved_keys() -> ItemKeyMap {
    let mut keys = ItemKeyMap::new();
    for (item, key) in [
        (EDITOR, "editor"),
        (OUTLINE, OUTLINE_KEY),
        (INSPECTOR, INSPECTOR_KEY),
        (TERMINAL, "terminal"),
    ] {
        keys.bind(item, key).unwrap();
    }
    keys
}

fn plugin_document() -> DockDocument {
    let split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(EDITOR), 1.0),
            (DockNode::tabs([OUTLINE, INSPECTOR]).with_selected(1), 3.0),
        ],
    )
    .unwrap();
    let layout = DockLayout::single(split).with_hidden_items([OUTLINE]);
    DockDocument::from_layout(&layout, &saved_keys(), None).unwrap()
}

fn empty_workspace() -> Dockspace {
    Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([])),
        DockPolicy::new(),
    )
    .unwrap()
}

fn fixed_grid(rows: usize, columns: usize) -> GridShape {
    GridShape::Fixed {
        rows: NonZeroUsize::new(rows).unwrap(),
        columns: NonZeroUsize::new(columns).unwrap(),
    }
}

fn pane(id: u64) -> DockNode {
    DockNode::pane(ItemId::try_from(id).unwrap())
}

fn assert_pruned_grid(source: &DockLayout, expected: &DockLayout, missing: &[u64]) {
    let original = Dockspace::from_layout(source.clone(), DockPolicy::new()).unwrap();
    let items = original.all_items();
    let mut saved = ItemKeyMap::new();
    for &item in &items {
        saved.bind(item, item.to_string()).unwrap();
    }
    let document = DockDocument::from_layout(source, &saved, None).unwrap();
    let mut keys = ItemKeyMap::new();
    let missing: Vec<_> = missing
        .iter()
        .map(|id| ExternalKey::new(id.to_string()))
        .collect();
    let (pruned, report) = document
        .into_layout_with_policy(&mut keys, UnknownKeyPolicy::Prune, |key| {
            !missing.contains(key)
        })
        .unwrap();
    assert_eq!(report.pruned_keys, missing);
    assert_eq!(report.unknown_keys, [] as [(ItemId, ExternalKey); 0]);
    assert!(missing.iter().all(|key| keys.id_of(key).is_none()));
    let surviving = items.len() - missing.len();
    assert_eq!(keys.iter().count(), surviving);
    assert_eq!(keys.ensure_item("next").get(), surviving as u64 + 1);
    assert_eq!(
        DockDocument::from_layout(&pruned, &keys, None).unwrap(),
        DockDocument::from_layout(expected, &saved, None).unwrap()
    );
}

#[test]
fn prune_fixed_grid_matches_closing_missing_item() {
    let grid = DockNode::grid_with_weights(
        fixed_grid(2, 2),
        [0.25, 0.75],
        [0.75, 0.25],
        (1..=4).map(pane),
    )
    .unwrap();
    let source = DockLayout::single(grid);
    let mut closed = Dockspace::from_layout(source.clone(), DockPolicy::new()).unwrap();
    assert!(closed.remove_item(ItemId::const_new::<4>()).unwrap());
    assert_pruned_grid(&source, &closed.to_layout(), &[4]);
}

#[test]
fn prune_fixed_grid_keeps_shared_tracks_after_a_full_row_or_column_is_removed() {
    let row_weights = [0.125, 0.5, 0.375];
    let col_weights = [0.375, 0.5, 0.125];
    let grid = DockNode::grid_with_weights(
        fixed_grid(3, 3),
        row_weights,
        col_weights,
        (1..=9).map(pane),
    )
    .unwrap();
    let source = DockLayout::single(grid);
    let without_row = DockNode::grid_with_weights(
        fixed_grid(2, 3),
        [0.25, 0.75],
        col_weights,
        [1, 2, 3, 7, 8, 9].map(pane),
    )
    .unwrap();
    assert_pruned_grid(&source, &DockLayout::single(without_row), &[4, 5, 6]);
    let without_col = DockNode::grid_with_weights(
        fixed_grid(3, 2),
        row_weights,
        [0.75, 0.25],
        [1, 3, 4, 6, 7, 9].map(pane),
    )
    .unwrap();
    assert_pruned_grid(&source, &DockLayout::single(without_col), &[2, 5, 8]);
}

#[test]
fn prune_fixed_grid_diagonal_unwraps_rows_without_reordering_cells() {
    let grid = DockNode::grid_with_weights(
        fixed_grid(2, 2),
        [0.25, 0.75],
        [0.75, 0.25],
        (1..=4).map(pane),
    )
    .unwrap();
    let diagonal = DockNode::split(Axis::Vertical, [(pane(2), 0.25), (pane(3), 0.75)]).unwrap();
    assert_pruned_grid(
        &DockLayout::single(grid),
        &DockLayout::single(diagonal),
        &[1, 4],
    );
}

#[test]
fn prune_fixed_grid_flattens_same_axis_splits() {
    let pair = |axis| DockNode::equal_split(axis, [pane(1), pane(2)]).unwrap();
    let horizontal = DockNode::grid(
        fixed_grid(2, 2),
        [pair(Axis::Horizontal), pane(3), pane(4), pane(5)],
    )
    .unwrap();
    let row = DockNode::split(
        Axis::Horizontal,
        [(pane(1), 0.25), (pane(2), 0.25), (pane(3), 0.5)],
    )
    .unwrap();
    assert_pruned_grid(
        &DockLayout::single(horizontal),
        &DockLayout::single(row),
        &[4, 5],
    );

    let vertical = DockNode::grid(
        fixed_grid(2, 2),
        [pair(Axis::Vertical), pane(3), pane(4), pane(5)],
    )
    .unwrap();
    let bottom = DockNode::equal_split(Axis::Horizontal, [pane(4), pane(5)]).unwrap();
    let rows = DockNode::split(
        Axis::Vertical,
        [(pane(1), 0.25), (pane(2), 0.25), (bottom, 0.5)],
    )
    .unwrap();
    assert_pruned_grid(
        &DockLayout::single(vertical),
        &DockLayout::single(rows),
        &[3],
    );
}

#[test]
fn prune_fixed_grid_unwraps_one_cell_and_retires_an_empty_grid() {
    let source = DockLayout::single(DockNode::grid(fixed_grid(2, 2), (1..=4).map(pane)).unwrap());
    assert_pruned_grid(&source, &DockLayout::single(pane(3)), &[1, 2, 4]);
    let mut empty = source.clone();
    empty.surfaces[0].main = None;
    assert_pruned_grid(&source, &empty, &[1, 2, 3, 4]);
}

#[test]
fn prune_auto_grid_keeps_single_child_in_the_declaration() {
    let source = DockLayout::single(DockNode::grid(GridShape::Auto, [pane(1), pane(2)]).unwrap());
    let expected = DockLayout::single(DockNode::grid(GridShape::Auto, [pane(2)]).unwrap());
    assert_pruned_grid(&source, &expected, &[1]);
}

fn editor_only(key: &ExternalKey) -> bool {
    key.as_str() == "editor"
}

fn load_without_plugins(document: &DockDocument) -> (Dockspace, ItemKeyMap, RestoreReport) {
    let mut workspace = empty_workspace();
    let mut keys = ItemKeyMap::new();
    let report = workspace
        .load_document_with_policy(
            DockDocument::from_json(&document.to_json().unwrap()).unwrap(),
            &mut keys,
            UnknownKeyPolicy::HidePlaceholder,
            editor_only,
        )
        .unwrap();
    (workspace, keys, report)
}

#[test]
fn declarative_restore_resaves_only_explicit_hidden_keys() {
    let document = plugin_document();
    let mut keys = ItemKeyMap::new();
    let (layout, report) = document
        .clone()
        .into_layout_with_policy(&mut keys, UnknownKeyPolicy::HidePlaceholder, editor_only)
        .unwrap();

    assert_eq!(report.unknown_keys.len(), 2);
    assert_eq!(
        DockDocument::from_layout(&layout, &keys, None).unwrap(),
        document
    );
}

#[test]
fn workspace_resave_preserves_the_selected_plugin_slot_for_reinstall() {
    let document = plugin_document();
    let (mut workspace, mut keys, report) = load_without_plugins(&document);
    let outline = keys.id_of(&ExternalKey::from(OUTLINE_KEY)).unwrap();
    let inspector = keys.id_of(&ExternalKey::from(INSPECTOR_KEY)).unwrap();
    assert_eq!(
        report.unknown_keys,
        [
            (outline, ExternalKey::from(OUTLINE_KEY)),
            (inspector, ExternalKey::from(INSPECTOR_KEY)),
        ]
    );
    let placeholder = workspace.item_location(inspector).unwrap();
    assert!(!placeholder.visible && !placeholder.active);
    assert_eq!(placeholder.tab_index, Some(1));

    let resaved = workspace.save_document(&keys, None).unwrap();
    assert_eq!(resaved, document);
    let report = workspace
        .load_document_with_policy(
            resaved,
            &mut keys,
            UnknownKeyPolicy::HidePlaceholder,
            |_| true,
        )
        .unwrap();
    assert_eq!(report.unknown_keys, [] as [(ItemId, ExternalKey); 0]);
    assert!(!workspace.item_location(outline).unwrap().visible);
    let reinstalled = workspace.item_location(inspector).unwrap();
    assert!(reinstalled.visible && reinstalled.active);
    assert_eq!(reinstalled.tab_index, placeholder.tab_index);
    assert_eq!(workspace.save_document(&keys, None).unwrap(), document);
}

#[test]
fn temporary_hidden_tab_selection_survives_a_visible_fallback_and_reload() {
    // Both direct and nested layout tabs can contain the saved selection.
    for tab in [
        TabDecl::Item(INSPECTOR),
        DockNode::tabs([INSPECTOR]).named_tab("Plugin"),
    ] {
        let main = DockNode::composed_tabs([EDITOR.into(), tab]).with_selected(1);
        let document =
            DockDocument::from_layout(&DockLayout::single(main), &saved_keys(), None).unwrap();
        let (mut workspace, mut keys, _) = load_without_plugins(&document);
        let editor = keys.id_of(&ExternalKey::from("editor")).unwrap();
        let inspector = keys.id_of(&ExternalKey::from(INSPECTOR_KEY)).unwrap();
        let editor_node = workspace.item_location(editor).unwrap().node;

        let assert_visible = |workspace: &Dockspace, expected| {
            assert_eq!(workspace.active_items(MAIN_SURFACE), [expected]);
            assert!(workspace.item_location(expected).unwrap().active);
            let solved = workspace
                .solve(
                    MAIN_SURFACE,
                    LogicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap(),
                    LayoutDirection::Ltr,
                    &DefaultMetrics,
                )
                .unwrap();
            assert_eq!(
                solved.all_panes().map(|pane| pane.item).collect::<Vec<_>>(),
                [expected]
            );
        };
        assert_visible(&workspace, editor);
        assert_eq!(workspace.focusable_tabs_nodes(MAIN_SURFACE), [editor_node]);
        let members = workspace.tabs_members(editor_node).unwrap();
        assert!(members[0].visible && members[0].selected);
        assert!(!members[1].visible && !members[1].selected);
        let layout = workspace.to_layout();
        assert_eq!(layout.placeholder_hidden_items, BTreeSet::from([inspector]));
        assert!(layout.hidden_items.is_empty());
        let resaved = workspace.save_document(&keys, None).unwrap();
        assert_eq!(resaved, document);
        workspace
            .load_document(resaved, &mut keys, |_| true)
            .unwrap();
        assert_visible(&workspace, inspector);
        assert!(workspace.to_layout().placeholder_hidden_items.is_empty());
        assert_eq!(workspace.save_document(&keys, None).unwrap(), document);
        assert!(
            workspace
                .select_tab(
                    workspace.item_location(editor).unwrap().node,
                    TabKey::Item(editor)
                )
                .unwrap()
        );
        assert_visible(&workspace, editor);
    }
}

#[test]
fn explicitly_hiding_a_placeholder_persists_and_emits_only_layout_changed() {
    let (mut workspace, mut keys, _) = load_without_plugins(&plugin_document());
    let inspector = keys.id_of(&ExternalKey::from(INSPECTOR_KEY)).unwrap();
    workspace.drain_events();
    let before = workspace.revision();
    let version = before.version;

    assert!(workspace.set_item_visibility(inspector, false).unwrap());
    assert_eq!(workspace.geometry_version(), before.geometry);
    assert_eq!(workspace.z_order_version(), before.z_order);
    assert_eq!(workspace.durable_version(), before.durable + 1);
    assert!(!workspace.item_location(inspector).unwrap().visible);
    assert_eq!(
        workspace.drain_events(),
        [DockEvent::LayoutChanged {
            version: version + 1
        }]
    );
    assert!(!workspace.set_item_visibility(inspector, false).unwrap());
    assert_eq!(workspace.drain_events(), [] as [DockEvent; 0]);

    let saved = workspace.save_document(&keys, None).unwrap();
    assert_eq!(
        saved.hidden_keys,
        BTreeSet::from([
            ExternalKey::from(OUTLINE_KEY),
            ExternalKey::from(INSPECTOR_KEY)
        ])
    );
    workspace.load_document(saved, &mut keys, |_| true).unwrap();
    assert!(!workspace.item_location(inspector).unwrap().visible);
}

#[test]
fn revealing_a_placeholder_restores_visibility_and_focus() {
    let document = plugin_document();
    let (mut workspace, keys, _) = load_without_plugins(&document);
    let inspector = keys.id_of(&ExternalKey::from(INSPECTOR_KEY)).unwrap();
    workspace.drain_events();
    workspace.drain_effects();
    let version = workspace.version();

    assert!(workspace.reveal_and_activate_item(inspector).unwrap());
    let item = workspace.item_location(inspector).unwrap();
    assert!(item.visible && item.active);
    assert_eq!(item.tab_index, Some(1));
    assert_eq!(
        workspace.drain_events(),
        [
            DockEvent::ItemVisibilityChanged {
                item: inspector,
                visible: true
            },
            DockEvent::LayoutChanged {
                version: version + 1
            },
        ]
    );
    assert_eq!(
        workspace.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: inspector
        }]
    );
    assert!(!workspace.set_item_visibility(inspector, true).unwrap());
    assert_eq!(workspace.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(workspace.save_document(&keys, None).unwrap(), document);
}

#[test]
fn edge_dock_values_one_ulp_from_defaults_round_trip_exactly() {
    let defaults = EdgeDockPolicy::default_for(DockSide::Bottom);
    let min_size = defaults.min_size.next_down();
    let strip_extent = defaults.collapsed_strip_extent.next_up();
    let mut layout = DockLayout::single(DockNode::pane(EDITOR));
    layout.surfaces[0].edge_docks.push(
        EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(TERMINAL)),
            260.0,
        )
        .with_limits(min_size, Some(min_size))
        .with_collapsed_strip(strip_extent),
    );

    let mut keys = saved_keys();
    let document = DockDocument::from_layout(&layout, &keys, None).unwrap();
    let decoded = DockDocument::from_json(&document.to_json().unwrap()).unwrap();
    let edge = &decoded.surfaces[0].edge_docks[0];
    assert_eq!(
        (
            edge.min_size.map(f64::to_bits),
            edge.collapsed_strip_extent.map(f64::to_bits)
        ),
        (Some(min_size.to_bits()), Some(strip_extent.to_bits()))
    );
    let (restored, _) = decoded.into_layout(&mut keys, |_| true).unwrap();
    assert_eq!(restored, layout);
}

#[test]
fn split_weight_encoding_is_scale_invariant_on_both_axes() {
    let mut keys = saved_keys();
    for axis in [Axis::Horizontal, Axis::Vertical] {
        for scale in WEIGHT_SCALES {
            let split = DockNode::split(
                axis,
                [
                    (DockNode::pane(EDITOR), 2.0 * scale),
                    (DockNode::pane(TERMINAL), 3.0 * scale),
                ],
            )
            .unwrap();
            let document =
                DockDocument::from_layout(&DockLayout::single(split), &keys, None).unwrap();
            let encoded = serde_json::to_value(&document).unwrap();
            assert_eq!(
                encoded["nodes"][0]["weights"],
                json!([0.4, 0.6]),
                "{axis:?}, scale {scale:e}"
            );

            let mut workspace = empty_workspace();
            let decoded = DockDocument::from_json(&document.to_json().unwrap()).unwrap();
            workspace
                .load_document(decoded, &mut keys, |_| true)
                .unwrap();
            assert_eq!(workspace.save_document(&keys, None).unwrap(), document);
        }
    }
}

#[test]
fn workspace_canonicalization_preserves_weights_before_saving() {
    let keys = saved_keys();
    for (weights, expected) in [
        (
            [2.0 * WEIGHT_SCALES[3], 3.0 * WEIGHT_SCALES[3]],
            json!([0.4, 0.6]),
        ),
        ([f64::from_bits(1), f64::MAX], json!([0.000_001, 0.999_999])),
    ] {
        let split = DockNode::split(
            Axis::Horizontal,
            [
                (DockNode::pane(EDITOR), weights[0]),
                (DockNode::pane(TERMINAL), weights[1]),
            ],
        )
        .unwrap();
        let workspace =
            Dockspace::from_layout(DockLayout::single(split), DockPolicy::new()).unwrap();
        let saved = workspace.save_document(&keys, None).unwrap();
        let encoded = serde_json::to_value(saved).unwrap();
        assert_eq!(encoded["nodes"][0]["weights"], expected, "{weights:?}");
    }
}

#[test]
fn grid_weight_encoding_is_scale_invariant_on_both_axes() {
    let mut keys = saved_keys();
    let two = NonZeroUsize::new(2).unwrap();
    for scale in WEIGHT_SCALES {
        let grid = DockNode::grid_with_weights(
            GridShape::Fixed {
                rows: two,
                columns: two,
            },
            vec![2.0 * scale, 3.0 * scale],
            vec![3.0 * scale, 2.0 * scale],
            [EDITOR, OUTLINE, INSPECTOR, TERMINAL].map(DockNode::pane),
        )
        .unwrap();
        let document = DockDocument::from_layout(&DockLayout::single(grid), &keys, None).unwrap();
        let encoded = serde_json::to_value(&document).unwrap();
        assert_eq!(
            (
                &encoded["nodes"][0]["row_weights"],
                &encoded["nodes"][0]["col_weights"]
            ),
            (&json!([0.4, 0.6]), &json!([0.6, 0.4])),
            "scale {scale:e}"
        );

        let mut workspace = empty_workspace();
        let decoded = DockDocument::from_json(&document.to_json().unwrap()).unwrap();
        workspace
            .load_document(decoded, &mut keys, |_| true)
            .unwrap();
        assert_eq!(workspace.save_document(&keys, None).unwrap(), document);
    }
}
