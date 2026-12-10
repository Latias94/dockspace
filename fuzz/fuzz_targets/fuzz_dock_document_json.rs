#![no_main]

use std::collections::BTreeSet;

use dockspace::{
    DefaultMetrics, DockDocument, DockLayout, DockNode, DockPolicy, Dockspace, ExternalKey, ItemId,
    ItemKeyMap, LayoutDirection, LogicalRect, MAIN_SURFACE, SolvedTree, SurfaceKind,
    UnknownKeyPolicy,
};
use libfuzzer_sys::fuzz_target;

fn assert_tree_valid(tree: &SolvedTree, clip: LogicalRect) {
    let eps = 1e-3;
    for pane in &tree.panes {
        assert!(pane.layout_bounds.x().is_finite() && pane.layout_bounds.y().is_finite());
        assert!(
            pane.layout_bounds.width().is_finite()
                && pane.layout_bounds.width() >= 0.0
                && pane.layout_bounds.height().is_finite()
                && pane.layout_bounds.height() >= 0.0
        );
        assert!(pane.clip_bounds.x() >= clip.x() - eps);
        assert!(pane.clip_bounds.y() >= clip.y() - eps);
        assert!(pane.clip_bounds.max().x() <= clip.max().x() + eps);
        assert!(pane.clip_bounds.max().y() <= clip.max().y() + eps);
    }
    for i in 0..tree.panes.len() {
        for j in (i + 1)..tree.panes.len() {
            let a = tree.panes[i].clip_bounds;
            let b = tree.panes[j].clip_bounds;
            let ox = a.max().x().min(b.max().x()) - a.x().max(b.x());
            let oy = a.max().y().min(b.max().y()) - a.y().max(b.y());
            assert!(
                ox <= eps || oy <= eps,
                "overlapping solved panes after document load: {a:?} vs {b:?}"
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    // Limit huge degenerate allocations while still exercising deep adversarial JSON trees.
    if data.len() > 16_384 {
        return;
    }

    let Ok(doc) = serde_json::from_slice::<DockDocument>(data) else {
        return;
    };

    // Migration must never panic even on hostile schema versions or malformed nodes.
    let mut candidates = vec![doc.clone()];
    if let Ok(migrated) = doc.migrate_to_current() {
        candidates.push(migrated);
    }

    for candidate in candidates {
        for policy in [
            UnknownKeyPolicy::KeepVisible,
            UnknownKeyPolicy::HidePlaceholder,
            UnknownKeyPolicy::Prune,
        ] {
            let mut ds = Dockspace::from_layout(
                DockLayout::single(DockNode::central_tabs([
                    ItemId::const_new::<1>(),
                    ItemId::const_new::<2>(),
                    ItemId::const_new::<3>(),
                ])),
                DockPolicy::default(),
            )
            .expect("baseline workspace");
            let mut keys = ItemKeyMap::new();
            keys.bind(ItemId::const_new::<1>(), ExternalKey::new("a"))
                .expect("a");
            keys.bind(ItemId::const_new::<2>(), ExternalKey::new("b"))
                .expect("b");
            keys.bind(ItemId::const_new::<3>(), ExternalKey::new("c"))
                .expect("c");

            let before_layout = ds.to_layout();
            let before_ver = ds.version();
            let before_keys = keys.clone();

            if ds
                .load_document_with_policy(candidate.clone(), &mut keys, policy, |k| {
                    matches!(k.as_str(), "a" | "b" | "c")
                })
                .is_ok()
            {
                assert_eq!(ds.surface_kind(MAIN_SURFACE), Some(SurfaceKind::Main));
                let all = ds.all_items();
                let uniq: BTreeSet<ItemId> = all.iter().copied().collect();
                assert_eq!(
                    all.len(),
                    uniq.len(),
                    "duplicate items loaded from document"
                );

                let m = DefaultMetrics;
                for bounds in [
                    LogicalRect::new(0.0, 0.0, 1280.0, 760.0).expect("normal"),
                    LogicalRect::new(0.0, 0.0, 180.0, 140.0).expect("narrow"),
                ] {
                    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
                        for sid in ds.surfaces() {
                            let solved = ds.solve(sid, bounds, dir, &m).expect("solve loaded");
                            if let Some(main) = &solved.main {
                                assert_tree_valid(main, bounds);
                            }
                            for dock in &solved.edge_docks {
                                if let Some(tree) = &dock.tree {
                                    assert_tree_valid(tree, bounds);
                                }
                            }
                            for fl in &solved.contained {
                                assert_tree_valid(&fl.tree, fl.clip_bounds);
                            }
                        }
                    }
                }

                assert!(
                    all.iter().all(|&item| keys.key_of(item).is_some()),
                    "loaded items must have keys"
                );
                let saved = ds
                    .save_document(&keys, Some(1))
                    .expect("save with complete keys");
                let json = serde_json::to_string(&saved).expect("serialize saved doc");
                let document: DockDocument =
                    serde_json::from_str(&json).expect("re-parse saved doc");
                let mut restored = Dockspace::from_layout(
                    DockLayout::single(DockNode::central_tabs([])),
                    DockPolicy::default(),
                )
                .expect("fresh workspace");
                let mut restored_keys = keys.clone();
                // The first load already applied its unknown-key policy. All saved keys are known
                // here so this load must preserve that exact visibility and structure.
                restored
                    .load_document(document, &mut restored_keys, |_| true)
                    .expect("reload saved doc");
                assert_eq!(restored.all_items(), all);
                let expected = ds.to_layout();
                let actual = restored.to_layout();
                assert_eq!(actual.hidden_items, expected.hidden_items);
                assert_eq!(actual.surfaces, expected.surfaces);
            } else {
                // Atomic rollback guarantee on every rejected document!
                assert_eq!(ds.to_layout(), before_layout);
                assert_eq!(ds.version(), before_ver);
                assert_eq!(keys, before_keys);
            }
        }
    }
});
