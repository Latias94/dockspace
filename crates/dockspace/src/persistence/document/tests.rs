use std::sync::Arc;

use crate::behavior_tests::support::{self, TestPresentationHost};
use crate::engine::surface_recovery::SurfaceRecoveryBootstrap;
use crate::engine::transition::InputOutcome;
use crate::engine::{DockEngine, EngineInput};
use crate::geometry::{PhysicalRect, ScaleFactor};
use crate::graph::{Node, RootRecord, SurfacePresentation, Workspace};
use crate::ids::{ItemId, PresentationIdentityFrontier, RootId, StableInputSourceId, SurfaceId};
use crate::input::intent::{Authority, AuthorityUnavailableReason};
use crate::model::DockspaceView;
use crate::persistence::item_key::{
    ExternalItemKeyMap, ExternalItemKeyMapError, ExternalItemKeyRestoreError,
    ExternalItemKeySnapshot, SnapshotExternalItemKeyEntry,
};
use crate::persistence::placement::{
    NativeSurfaceHostPreference, ViewportPlacementPreference, ViewportPlacementPreferences,
    ViewportPlacementSnapshot,
};
use crate::platform::focus::{FocusObservationGeneration, unknown_focus_observation};
use crate::platform::viewport::{
    CoordinateObservationGeneration, PlatformSnapshotGeneration, PresentationObservationGeneration,
    ViewportRole, WindowToken,
};
use crate::platform::{
    ObservedWindow, PlatformCapabilities, PlatformCapability, PlatformSnapshot,
    WindowCoordinateObservation, WindowPresentationObservation, WindowPresentationState,
};
use crate::policy::DockPolicy;

use super::{
    BoundDocumentState, DockspaceDocument, DockspaceDocumentCaptureError,
    DockspaceDocumentEnvelope, DockspaceDocumentId, DockspaceDocumentRestoreError,
    NativeSurfaceHostPreferenceError, binding_hash,
};

const DOCUMENT_ID: DockspaceDocumentId = DockspaceDocumentId::from_bytes(*b"malformed-map-id");

#[test]
fn document_identity_uses_big_endian_integers_and_a_stable_name_digest() {
    const INTEGER_ID: DockspaceDocumentId =
        DockspaceDocumentId::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
    assert_eq!(
        INTEGER_ID.as_bytes(),
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    );
    assert_eq!(
        DockspaceDocumentId::from_name("abc").as_bytes(),
        [
            0x64, 0x37, 0xb3, 0xac, 0x38, 0x46, 0x51, 0x33, 0xff, 0xb6, 0x3b, 0x75, 0x27, 0x3a,
            0x8d, 0xb5
        ]
    );
    assert_ne!(
        DockspaceDocumentId::from_name("abc"),
        DockspaceDocumentId::from_name("ABC")
    );
}

fn workspace() -> Workspace {
    let mut builder = Workspace::builder();
    let tabs = builder.insert_node(Node::tabs([ItemId::new(1)]));
    builder.set_root(RootId::new(1), RootRecord::new(tabs));
    builder.set_surface(
        SurfaceId::new(1),
        SurfacePresentation::with_main(RootId::new(1)),
    );
    builder.build().expect("fixture workspace must be valid")
}

fn item_keys() -> ExternalItemKeyMap {
    let mut keys = ExternalItemKeyMap::new();
    keys.ensure("pane/one")
        .expect("fixture key assignment must fit");
    keys
}

fn engine() -> DockEngine {
    DockEngine::new(workspace(), DockPolicy::default())
        .expect("fixture workspace must initialize an engine")
}

fn profile_engine(surfaces: &[u64]) -> DockEngine {
    let mut builder = Workspace::builder();
    for (index, &surface) in surfaces.iter().enumerate() {
        let tabs = builder.insert_node(Node::tabs([ItemId::new(index as u64 + 1)]));
        builder.set_root(RootId::new(surface), RootRecord::new(tabs));
        builder.set_surface(
            SurfaceId::new(surface),
            SurfacePresentation::with_main(RootId::new(surface)),
        );
    }
    DockEngine::new(
        builder.build().expect("profile workspace must be valid"),
        DockPolicy::default(),
    )
    .expect("profile engine must initialize")
}

fn profile_item_keys() -> ExternalItemKeyMap {
    let mut keys = ExternalItemKeyMap::new();
    keys.ensure_all(["pane/one", "pane/two", "pane/three"])
        .expect("profile item keys must allocate");
    keys
}

fn profile_preferences() -> ViewportPlacementPreferences {
    let mut preferences = ViewportPlacementPreferences::new();
    preferences.set_native_host(SurfaceId::new(1), NativeSurfaceHostPreference::Root);
    preferences.set_native_host(
        SurfaceId::new(2),
        NativeSurfaceHostPreference::Child {
            recovery_host: SurfaceId::new(1),
        },
    );
    preferences.set_native_host(SurfaceId::new(3), NativeSurfaceHostPreference::Root);
    preferences
}

fn profile_document(preferences: &ViewportPlacementPreferences) -> DockspaceDocument {
    DockspaceDocument::capture_state(
        DOCUMENT_ID,
        1,
        &profile_engine(&[1, 2, 3]),
        &profile_item_keys(),
        preferences,
    )
    .expect("profile document must capture")
}

fn rebind_hash(document: &mut DockspaceDocument) {
    document.binding_hash = binding_hash(
        document.document_id,
        document.generation,
        document.presentation_identity_frontier,
        &document.workspace,
        &document.external_item_keys,
        &document.viewport_placements,
    )
    .expect("mutated profile must remain canonically encodable");
}

#[test]
fn external_item_scope_existing_keys_preserve_shared_allocation() {
    let mut binding = BoundDocumentState::from_parts(
        DOCUMENT_ID,
        Some(0),
        profile_item_keys(),
        ViewportPlacementPreferences::new(),
    );
    let frozen = binding.item_identity_scope();
    let before = ExternalItemKeySnapshot::capture(&binding.external_item_keys);

    assert_eq!(
        binding.ensure_external_item_key("pane/two").unwrap(),
        ItemId::new(2)
    );
    assert!(Arc::ptr_eq(&frozen, &binding.item_identity_scope()));
    binding
        .ensure_external_item_keys(["pane/three", "pane/one", "pane/three"])
        .unwrap();
    binding.ensure_external_item_keys([""; 0]).unwrap();
    assert!(Arc::ptr_eq(&frozen, &binding.item_identity_scope()));
    assert_eq!(
        ExternalItemKeySnapshot::capture(&binding.external_item_keys),
        before
    );
}

#[test]
fn external_item_scope_single_allocation_preserves_frozen_scope() {
    let mut binding = BoundDocumentState::from_parts(
        DOCUMENT_ID,
        Some(0),
        item_keys(),
        ViewportPlacementPreferences::new(),
    );
    let frozen = binding.item_identity_scope();
    let added = binding.ensure_external_item_key("pane/new").unwrap();
    let current = binding.item_identity_scope();

    assert_eq!(added, ItemId::new(2));
    assert!(!Arc::ptr_eq(&frozen, &current));
    assert_eq!(frozen.len(), 1);
    assert!(!frozen.contains(&added));
    assert_eq!(current.len(), 2);
    assert!(current.contains(&ItemId::new(1)));
    assert!(current.contains(&added));
    assert_eq!(binding.ensure_external_item_key("pane/new").unwrap(), added);
    assert!(Arc::ptr_eq(&current, &binding.item_identity_scope()));
}

#[test]
fn external_item_scope_bulk_preserves_sparse_frontier_and_caller_order() {
    let keys = ExternalItemKeySnapshot {
        entries: vec![
            SnapshotExternalItemKeyEntry {
                external_key: "middle/existing".to_owned(),
                item_id: 42,
            },
            SnapshotExternalItemKeyEntry {
                external_key: "zulu/existing".to_owned(),
                item_id: 7,
            },
        ],
        next_item_id: Some(1_000),
    }
    .restore()
    .unwrap();
    let mut binding = BoundDocumentState::from_parts(
        DOCUMENT_ID,
        Some(0),
        keys,
        ViewportPlacementPreferences::new(),
    );
    let frozen = binding.item_identity_scope();
    binding
        .ensure_external_item_keys([
            "beta/new",
            "middle/existing",
            "alpha/new",
            "beta/new",
            "zulu/existing",
        ])
        .unwrap();
    let current = binding.item_identity_scope();

    assert!(!Arc::ptr_eq(&frozen, &current));
    assert_eq!(frozen.len(), 2);
    assert_eq!(current.len(), 4);
    for (key, item) in [
        ("beta/new", ItemId::new(1_000)),
        ("alpha/new", ItemId::new(1_001)),
    ] {
        assert_eq!(binding.item_id(key), Some(item));
        assert!(current.contains(&item));
        assert!(!frozen.contains(&item));
    }
    assert!(current.is_superset(&frozen));
    assert_eq!(
        binding.ensure_external_item_key("next/new").unwrap(),
        ItemId::new(1_002)
    );
    assert!(!current.contains(&ItemId::new(1_002)));
}

#[test]
fn external_item_scope_bulk_iterator_borrows_only_committed_new_ids() {
    let mut keys = profile_item_keys();
    {
        let mut added = keys
            .ensure_all_new_items(["beta/new", "pane/one", "alpha/new", "beta/new"])
            .unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(added.next(), Some(ItemId::new(5)));
        assert_eq!(added.len(), 1);
        assert_eq!(added.next(), Some(ItemId::new(4)));
        assert_eq!(added.len(), 0);
        assert_eq!(added.next(), None);
    }
    assert_eq!(keys.item_id("beta/new"), Some(ItemId::new(4)));
    assert_eq!(keys.item_id("alpha/new"), Some(ItemId::new(5)));
    assert_eq!(keys.ensure_all_new_items(["alpha/new"]).unwrap().len(), 0);
    assert_eq!(keys.ensure("next/new").unwrap(), ItemId::new(6));
}

#[test]
fn external_item_scope_failed_batches_preserve_scope_and_frontier() {
    for (item_id, next_item_id, batch, error) in [
        (
            7,
            10,
            ["new/a", "", "new/b"],
            ExternalItemKeyMapError::EmptyExternalKey,
        ),
        (
            u64::MAX - 1,
            u64::MAX,
            ["new/a", "pane/one", "new/b"],
            ExternalItemKeyMapError::ItemIdSpaceExhausted {
                requested_new_keys: 2,
            },
        ),
    ] {
        let before = ExternalItemKeySnapshot {
            entries: vec![SnapshotExternalItemKeyEntry {
                external_key: "pane/one".to_owned(),
                item_id,
            }],
            next_item_id: Some(next_item_id),
        };
        let mut binding = BoundDocumentState::from_parts(
            DOCUMENT_ID,
            Some(0),
            before.clone().restore().unwrap(),
            ViewportPlacementPreferences::new(),
        );
        let frozen = binding.item_identity_scope();

        assert_eq!(binding.ensure_external_item_keys(batch), Err(error));
        assert!(Arc::ptr_eq(&frozen, &binding.item_identity_scope()));
        assert_eq!(
            ExternalItemKeySnapshot::capture(&binding.external_item_keys),
            before
        );
    }
}

#[test]
fn document_round_trip_preserves_hosting_without_placement() {
    let preferences = profile_preferences();
    let document = profile_document(&preferences);
    let bytes = serde_json::to_vec(&document).expect("the document must encode");
    let decoded = serde_json::from_slice::<DockspaceDocumentEnvelope>(&bytes)
        .expect("the envelope must decode")
        .into_document()
        .expect("the document must be supported");
    let restored = decoded
        .restore(|_, _| true)
        .expect("the profile must restore");
    assert_eq!(restored.viewport_placements, preferences);
    assert_eq!(restored.viewport_placements.len(), 3);
    assert_eq!(restored.viewport_placements.iter().count(), 0);
    assert_eq!(
        crate::persistence::snapshot::WorkspaceSnapshot::capture(restored.restore.workspace())
            .expect("restored graph must capture"),
        document.workspace
    );
}

#[test]
fn document_components_require_explicit_nullable_fields() {
    let document = profile_document(&profile_preferences());
    let wire = serde_json::to_value(document).unwrap();
    assert_eq!(wire[0], 1);
    for component in ["workspace", "external_item_keys", "viewport_placements"] {
        assert!(wire[1][component].is_object());
    }
    for (path, field) in [
        ("/1/workspace/roots/0", "central"),
        ("/1/workspace/surfaces/0", "main_root"),
        ("/1/workspace/nodes/0/node", "selected"),
        ("/1/external_item_keys", "next_item_id"),
        ("/1/viewport_placements/placements/0", "native_host"),
        ("/1/viewport_placements/placements/0", "outer_rect"),
        ("/1/viewport_placements/placements/0", "inner_size"),
        ("/1/viewport_placements/placements/0", "scale_factor"),
        ("/1/viewport_placements/placements/0", "presentation"),
    ] {
        let mut incomplete = wire.clone();
        incomplete
            .pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field)
            .unwrap();
        assert!(
            serde_json::from_value::<DockspaceDocumentEnvelope>(incomplete).is_err(),
            "missing {path}/{field} must reject before normalization or hash validation"
        );
    }
    serde_json::from_value::<DockspaceDocumentEnvelope>(wire)
        .unwrap()
        .into_document()
        .unwrap()
        .restore(|_, _| true)
        .expect("explicit null remains a valid absence");
}

#[test]
fn metadata_only_rows_must_name_existing_workspace_surfaces() {
    let mut preferences = profile_preferences();
    preferences.set_native_host(SurfaceId::new(99), NativeSurfaceHostPreference::Root);
    assert!(matches!(
        DockspaceDocument::capture_state(
            DOCUMENT_ID,
            1,
            &profile_engine(&[1, 2, 3]),
            &profile_item_keys(),
            &preferences,
        ),
        Err(DockspaceDocumentCaptureError::UnknownPlacementSurface(surface))
            if surface == SurfaceId::new(99)
    ));
    let mut document = profile_document(&profile_preferences());
    document.viewport_placements = ViewportPlacementSnapshot::capture(&preferences);
    rebind_hash(&mut document);
    assert!(matches!(
        document.restore(|_, _| true),
        Err(DockspaceDocumentRestoreError::UnknownPlacementSurface(surface))
            if surface == SurfaceId::new(99)
    ));
}

#[test]
fn child_host_references_are_validated_during_capture_and_restore() {
    let child = SurfaceId::new(2);
    let cases = [
        (
            SurfaceId::new(99),
            false,
            NativeSurfaceHostPreferenceError::UnknownRecoveryHost {
                surface: child,
                recovery_host: SurfaceId::new(99),
            },
        ),
        (
            child,
            false,
            NativeSurfaceHostPreferenceError::SelfRecoveryHost { surface: child },
        ),
        (
            SurfaceId::new(1),
            true,
            NativeSurfaceHostPreferenceError::ChildRecoveryHost {
                surface: child,
                recovery_host: SurfaceId::new(1),
            },
        ),
    ];
    for (recovery_host, host_is_child, expected) in cases {
        let mut preferences = profile_preferences();
        preferences.set_native_host(child, NativeSurfaceHostPreference::Child { recovery_host });
        if host_is_child {
            preferences.set_native_host(
                recovery_host,
                NativeSurfaceHostPreference::Child {
                    recovery_host: SurfaceId::new(3),
                },
            );
        }
        assert!(matches!(
            DockspaceDocument::capture_state(
                DOCUMENT_ID,
                1,
                &profile_engine(&[1, 2, 3]),
                &profile_item_keys(),
                &preferences,
            ),
            Err(DockspaceDocumentCaptureError::NativeHostPreference(actual))
                if actual == expected
        ));
        let mut document = profile_document(&profile_preferences());
        document.viewport_placements = ViewportPlacementSnapshot::capture(&preferences);
        rebind_hash(&mut document);
        assert!(matches!(
            document.restore(|_, _| true),
            Err(DockspaceDocumentRestoreError::NativeHostPreference(actual))
                if actual == expected
        ));
    }
}

#[test]
fn publication_clears_a_removed_recovery_host_but_keeps_independent_placement() {
    let child = SurfaceId::new(2);
    let mut preferences = profile_preferences();
    let placement = ViewportPlacementPreference::new(
        child,
        PhysicalRect::new(-120.0, 80.0, 640.0, 480.0).unwrap(),
    )
    .unwrap()
    .with_scale_factor(ScaleFactor::new(1.5).unwrap())
    .with_presentation(crate::persistence::placement::WindowPresentationPreference::Maximized);
    preferences.set(placement);
    let bound = BoundDocumentState::from_parts(
        DOCUMENT_ID,
        Some(7),
        profile_item_keys(),
        preferences.clone(),
    );
    let engine = profile_engine(&[2, 3]);
    let candidate = bound.prepare_placement_publication(&engine).unwrap();
    assert_eq!(bound.viewport_placements(), &preferences);
    assert_eq!(bound.next_generation(), Some(7));
    assert_eq!(bound.document_id(), DOCUMENT_ID);
    assert_eq!(candidate.native_host(child), None);
    assert_eq!(candidate.get(child), Some(&placement));
    assert_eq!(
        candidate.surface_ids().collect::<Vec<_>>(),
        [child, SurfaceId::new(3)]
    );
    DockspaceDocument::capture_state(
        DOCUMENT_ID,
        7,
        &engine,
        &bound.external_item_keys,
        &candidate,
    )
    .unwrap()
    .restore(|_, _| true)
    .unwrap();
}

#[test]
fn publication_clears_invalid_unbound_chains_and_self_references_without_order_dependence() {
    let first = SurfaceId::new(1);
    let second = SurfaceId::new(2);
    let third = SurfaceId::new(3);
    for (source, intermediate, host) in [(first, second, third), (third, second, first)] {
        let mut preferences = ViewportPlacementPreferences::new();
        preferences.set_native_host(
            source,
            NativeSurfaceHostPreference::Child {
                recovery_host: intermediate,
            },
        );
        preferences.set_native_host(
            intermediate,
            NativeSurfaceHostPreference::Child {
                recovery_host: host,
            },
        );
        preferences.set_native_host(host, NativeSurfaceHostPreference::Root);
        let bound = BoundDocumentState::from_parts(
            DOCUMENT_ID,
            Some(0),
            profile_item_keys(),
            preferences.clone(),
        );
        let candidate = bound
            .prepare_placement_publication(&profile_engine(&[1, 2, 3]))
            .unwrap();
        assert_eq!(candidate.native_host(source), None);
        assert_eq!(
            candidate.native_host(intermediate),
            Some(NativeSurfaceHostPreference::Child {
                recovery_host: host
            })
        );
        assert_eq!(bound.viewport_placements(), &preferences);

        let without_host = bound
            .prepare_placement_publication(&profile_engine(&[source.get(), intermediate.get()]))
            .unwrap();
        assert!(without_host.is_empty());
    }
    let mut preferences = profile_preferences();
    preferences.set_native_host(
        second,
        NativeSurfaceHostPreference::Child {
            recovery_host: second,
        },
    );
    let bound =
        BoundDocumentState::from_parts(DOCUMENT_ID, Some(0), profile_item_keys(), preferences);
    let candidate = bound
        .prepare_placement_publication(&profile_engine(&[1, 2, 3]))
        .unwrap();
    assert_eq!(candidate.native_host(second), None);
    assert_eq!(candidate.len(), 2);
}

#[test]
fn publication_removes_a_retired_child_row_and_its_hints() {
    let child = SurfaceId::new(2);
    let mut preferences = profile_preferences();
    preferences.set(
        ViewportPlacementPreference::new(
            child,
            PhysicalRect::new(10.0, 20.0, 640.0, 480.0).unwrap(),
        )
        .unwrap(),
    );
    let bound =
        BoundDocumentState::from_parts(DOCUMENT_ID, Some(0), profile_item_keys(), preferences);
    let candidate = bound
        .prepare_placement_publication(&profile_engine(&[1, 3]))
        .unwrap();
    assert_eq!(candidate.native_host(child), None);
    assert!(candidate.get(child).is_none());
    assert_eq!(candidate.len(), 2);
}

#[test]
fn binding_hash_rejects_a_valid_native_host_profile_splice() {
    let mut document = profile_document(&profile_preferences());
    let mut other_preferences = profile_preferences();
    other_preferences.set_native_host(
        SurfaceId::new(2),
        NativeSurfaceHostPreference::Child {
            recovery_host: SurfaceId::new(3),
        },
    );
    let other = profile_document(&other_preferences);
    assert_ne!(document.binding_hash, other.binding_hash);
    document.viewport_placements = other.viewport_placements;
    assert!(matches!(
        document.restore(|_, _| panic!("spliced profile must reject before application lookup")),
        Err(DockspaceDocumentRestoreError::BindingHashMismatch)
    ));
}

#[test]
fn binding_hash_includes_visibility_even_when_the_tampered_layout_is_structurally_valid() {
    let mut document = profile_document(&profile_preferences());
    document.workspace.hidden_items.push(2);
    document.workspace.build_candidate(|_| true).unwrap();
    assert!(matches!(
        document.restore(|_, _| panic!("visibility splice must reject before application lookup")),
        Err(DockspaceDocumentRestoreError::BindingHashMismatch)
    ));
}

#[test]
fn prepared_restore_preserves_profile_surface_and_recovery_host_identities() {
    let mut preferences = profile_preferences();
    let rect = PhysicalRect::new(-40.0, 30.0, 800.0, 600.0).expect("placement must validate");
    preferences.set(
        ViewportPlacementPreference::new(SurfaceId::new(2), rect)
            .expect("nonempty child placement must validate"),
    );
    let mut active = profile_engine(&[10]);
    let bound = BoundDocumentState::from_parts(
        DOCUMENT_ID,
        Some(0),
        profile_item_keys(),
        ViewportPlacementPreferences::new(),
    );
    let prepared = bound
        .prepare_runtime_restore(&active, profile_document(&preferences), |_, _| true)
        .expect("same-lineage restore must prepare");
    assert_eq!(prepared.viewport_placements(), &preferences);
    let mut host = TestPresentationHost::new(&mut active);
    let frame = host.begin(&active);
    let (input, pending) = prepared
        .clone()
        .into_engine_input(frame.view())
        .expect("saved profile identities must survive preparation");
    let EngineInput::RestoreWorkspace(restore) = input else {
        panic!("prepared restore must produce one workspace replacement");
    };
    let view = DockspaceView::new(restore.workspace());
    let child = view
        .item(ItemId::new(2))
        .expect("child item must survive")
        .surface();
    let root = view
        .item(ItemId::new(1))
        .expect("host item must survive")
        .surface();
    assert_eq!(child, SurfaceId::new(2));
    assert_eq!(root, SurfaceId::new(1));
    assert_eq!(
        restore.presentation_identity_frontier(),
        active.presentation_identity_frontier()
    );
    assert_eq!(pending.viewport_placements(), &preferences);
    assert_eq!(
        pending.viewport_placements().native_host(child),
        Some(NativeSurfaceHostPreference::Child {
            recovery_host: root
        })
    );
    assert_eq!(
        pending.viewport_placements().native_host(root),
        Some(NativeSurfaceHostPreference::Root)
    );
    let placement = pending
        .viewport_placements()
        .get(child)
        .expect("placement must follow source");
    assert_eq!(placement.surface(), child);
    assert_eq!(placement.outer_rect(), rect);
    assert_eq!(prepared.viewport_placements(), &preferences);
    assert!(bound.viewport_placements().is_empty());
    assert!(active.workspace().surface(SurfaceId::new(10)).is_some());
}

#[test]
fn public_document_restore_merges_higher_live_frontiers_before_publication() {
    use crate::geometry::{LogicalRect, LogicalSize};
    use crate::model::{
        DockspaceContainedLayout, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
        DockspaceSurfaceLayout, FloatingPresentationId,
    };
    use crate::runtime::{
        DockspaceSession, HostInputOutcome,
        paint::{SurfaceUnavailableReason, UniformSurfaceMetrics},
        persistence::DockspaceDocumentBootstrap,
    };

    let bootstrap = || {
        let mut bootstrap = DockspaceDocumentBootstrap::new(DOCUMENT_ID);
        bootstrap
            .ensure_items(["pane/one", "pane/two", "pane/three"])
            .unwrap();
        bootstrap
    };
    let layout = |surface, main, contained, floating| {
        DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SurfaceId::new(surface),
            DockspaceRootLayout::new(
                RootId::new(main),
                DockspaceNode::central_tabs([ItemId::new(1), ItemId::new(2)]),
            ),
        )
        .with_contained(DockspaceContainedLayout::new(
            FloatingPresentationId::new(floating),
            DockspaceRootLayout::new(
                RootId::new(contained),
                DockspaceNode::tabs([ItemId::new(3)]),
            ),
            LogicalRect::new(100.0, 80.0, 320.0, 240.0).unwrap(),
        ))])
        .unwrap()
    };
    let mut source = DockspaceSession::from_persistent_layout(
        layout(1, 1, 2, 1),
        DockPolicy::default(),
        bootstrap(),
    )
    .unwrap();
    let older = source.save_document_json().unwrap();
    let mut target = DockspaceSession::from_persistent_layout(
        layout(100, 200, 201, 300),
        DockPolicy::default(),
        bootstrap(),
    )
    .unwrap();
    let before = target.version();
    let prepared = target
        .prepare_document_restore_json(&older, |document, key| {
            document == DOCUMENT_ID && matches!(key, "pane/one" | "pane/two" | "pane/three")
        })
        .unwrap();

    {
        let frame = target.begin_document_restore_frame(&prepared).unwrap();
        assert_eq!(
            frame.view().item(ItemId::new(1)).unwrap().root(),
            RootId::new(1)
        );
    }
    assert_eq!(target.version(), before);
    assert!(target.view().surface(SurfaceId::new(100)).is_some());

    let mut frame = target.begin_document_restore_frame(&prepared).unwrap();
    frame
        .measure_surface(
            SurfaceId::new(1),
            UniformSurfaceMetrics::new(
                LogicalRect::new(0.0, 0.0, 900.0, 650.0).unwrap(),
                LogicalSize::new(48.0, 32.0).unwrap(),
                96.0,
            )
            .unwrap(),
        )
        .unwrap();
    let report = frame
        .commit()
        .expect("the merged frontier must satisfy publication proof");
    assert!(matches!(
        report.inputs(),
        [HostInputOutcome::DocumentRestored { previous, current }]
            if *previous == before && *current == target.version()
    ));
    assert_eq!(target.version().epoch().get(), before.epoch().get() + 1);
    assert_eq!(
        target.view().item(ItemId::new(1)).unwrap().root(),
        RootId::new(1)
    );
    let contained = target.view().item(ItemId::new(3)).unwrap();
    assert_eq!(contained.surface(), SurfaceId::new(1));
    assert_eq!(contained.root(), RootId::new(2));
    assert_eq!(contained.contained(), Some(FloatingPresentationId::new(1)));

    let saved = target.save_document_json().unwrap();
    let document = serde_json::from_slice::<DockspaceDocumentEnvelope>(&saved)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(
        document.presentation_identity_frontier,
        PresentationIdentityFrontier::from_counters(100, 201, 300)
    );

    let mut frame = target.begin_host_frame().unwrap();
    frame
        .float_item_current(ItemId::new(2), SurfaceId::new(1))
        .unwrap();
    let floated = frame.view().item(ItemId::new(2)).unwrap();
    assert_eq!(floated.root(), RootId::new(202));
    assert_eq!(floated.contained(), Some(FloatingPresentationId::new(301)));
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

#[test]
fn capture_uses_explicit_roles_retains_unbound_rows_and_prunes_removed_surfaces() {
    let mut engine = profile_engine(&[1, 2, 3]);
    let mut host = TestPresentationHost::new(&mut engine);
    let provider = host.platform_provider();
    let source = StableInputSourceId::new(0xd0c5_0000_0000_0301);
    let expected = engine.version();
    let root = support::submit_input(
        &mut engine,
        &mut host,
        source,
        EngineInput::RegisterViewport {
            provider,
            expected,
            surface: SurfaceId::new(1),
            token: WindowToken::new(41),
            role: ViewportRole::Root,
            recovery_target: None,
        },
    )
    .expect("native root registration must reduce");
    assert!(matches!(
        root.reduced_inputs()[0].outcome(),
        InputOutcome::ViewportRegistered { .. }
    ));
    let expected = engine.version();
    let child = support::submit_input(
        &mut engine,
        &mut host,
        source,
        EngineInput::BootstrapChildViewport {
            provider,
            expected,
            surface: SurfaceId::new(2),
            token: WindowToken::new(42),
            recovery: SurfaceRecoveryBootstrap::new(SurfaceId::new(1)),
        },
    )
    .expect("native child bootstrap must reduce");
    assert!(matches!(
        child.reduced_inputs()[0].outcome(),
        InputOutcome::ViewportRegistered { .. }
    ));
    let mut previous = profile_preferences();
    previous.set_native_host(
        SurfaceId::new(1),
        NativeSurfaceHostPreference::Child {
            recovery_host: SurfaceId::new(3),
        },
    );
    previous.set_native_host(
        SurfaceId::new(2),
        NativeSurfaceHostPreference::Child {
            recovery_host: SurfaceId::new(3),
        },
    );
    previous.set_native_host(SurfaceId::new(99), NativeSurfaceHostPreference::Root);
    let unbound_placement = ViewportPlacementPreference::new(
        SurfaceId::new(3),
        PhysicalRect::new(-900.0, 60.0, 640.0, 480.0).expect("unbound placement must validate"),
    )
    .expect("nonempty unbound placement must validate");
    previous.set(unbound_placement);
    let bound = BoundDocumentState::from_parts(DOCUMENT_ID, Some(0), profile_item_keys(), previous);
    let captured = bound
        .prepare_capture(&engine)
        .expect("explicit roles must capture");
    let restored = captured
        .document
        .restore(|_, _| true)
        .expect("captured profile must restore");
    let mut expected_preferences = profile_preferences();
    expected_preferences.set(unbound_placement);
    assert_eq!(restored.viewport_placements, expected_preferences);
    assert!(
        restored
            .viewport_placements
            .get(SurfaceId::new(1))
            .is_none()
    );
    assert!(
        restored
            .viewport_placements
            .get(SurfaceId::new(2))
            .is_none()
    );
    assert!(engine.viewport().viewport(SurfaceId::new(3)).is_none());

    let InputOutcome::ViewportRegistered { binding: root } = root.reduced_inputs()[0].outcome()
    else {
        unreachable!("root registration was checked above");
    };
    let InputOutcome::ViewportRegistered { binding: child } = child.reduced_inputs()[0].outcome()
    else {
        unreachable!("child registration was checked above");
    };
    let outer = PhysicalRect::new(80.0, 60.0, 960.0, 720.0).expect("root placement must validate");
    let content =
        PhysicalRect::new(88.0, 90.0, 944.0, 682.0).expect("content bounds must validate");
    let scale = ScaleFactor::new(1.5).expect("native scale must validate");
    let windows = vec![
        ObservedWindow::new(*root)
            .with_coordinate_observation(WindowCoordinateObservation::new(
                *root,
                CoordinateObservationGeneration::new(1),
                Authority::Known(content),
                Authority::Known(outer),
                Authority::Known(scale),
                Authority::Known(scale),
            ))
            .with_presentation_observation(WindowPresentationObservation::new(
                *root,
                PresentationObservationGeneration::new(1),
                Authority::Known(WindowPresentationState::Visible),
            )),
        ObservedWindow::new(*child),
    ];
    let mut capabilities = PlatformCapabilities::default();
    capabilities.set_native_window_lifecycle(PlatformCapability::Supported);
    capabilities.set_authoritative_inventory(PlatformCapability::Supported);
    capabilities.set_global_window_placement(PlatformCapability::Supported);
    let snapshot = PlatformSnapshot::new(
        PlatformSnapshotGeneration::new(1),
        support::known_capability_observation(1, capabilities),
        unknown_focus_observation(
            FocusObservationGeneration::new(1),
            AuthorityUnavailableReason::NotReported,
        ),
        support::known_inventory_observation(1, &windows),
        windows,
        Vec::new(),
        support::unknown_work_area_observation(1),
    )
    .expect("root observation must validate");
    let expected_epoch = engine.version().epoch();
    support::submit_input(
        &mut engine,
        &mut host,
        source,
        EngineInput::PublishPlatformSnapshot {
            provider,
            expected_epoch,
            snapshot,
        },
    )
    .expect("root geometry must publish");
    let captured = bound
        .prepare_capture(&engine)
        .expect("observed root placement must capture");
    let restored = captured
        .document
        .restore(|_, _| true)
        .expect("root placement must restore");
    let placement = restored
        .viewport_placements
        .get(SurfaceId::new(1))
        .expect("root placement must persist");
    assert_eq!(placement.outer_rect(), outer);
    assert_eq!(placement.inner_size(), Some(content.size()));
    assert_eq!(placement.scale_factor(), Some(scale));
    assert_eq!(
        restored.viewport_placements.get(SurfaceId::new(3)),
        Some(&unbound_placement)
    );
    assert_eq!(
        restored.viewport_placements.native_host(SurfaceId::new(2)),
        Some(NativeSurfaceHostPreference::Child {
            recovery_host: SurfaceId::new(1)
        })
    );
}

#[test]
fn binding_valid_document_still_rejects_a_malformed_embedded_key_map() {
    let mut document = DockspaceDocument::capture_state(
        DOCUMENT_ID,
        1,
        &engine(),
        &item_keys(),
        &ViewportPlacementPreferences::new(),
    )
    .expect("fixture document must capture");
    document
        .external_item_keys
        .entries
        .push(SnapshotExternalItemKeyEntry {
            external_key: "pane/duplicate-id".to_owned(),
            item_id: 1,
        });
    document.binding_hash = binding_hash(
        document.document_id,
        document.generation,
        document.presentation_identity_frontier,
        &document.workspace,
        &document.external_item_keys,
        &document.viewport_placements,
    )
    .expect("malformed fixture remains canonically encodable");

    assert!(matches!(
        document.restore(|_, _| true),
        Err(DockspaceDocumentRestoreError::ExternalItemKeys(
            ExternalItemKeyRestoreError::DuplicateItemId { item_id: 1, .. }
        ))
    ));
}

#[test]
fn binding_valid_document_rejects_a_surface_frontier_behind_live_state() {
    let mut document = DockspaceDocument::capture_state(
        DOCUMENT_ID,
        1,
        &engine(),
        &item_keys(),
        &ViewportPlacementPreferences::new(),
    )
    .expect("fixture document must capture");
    document.presentation_identity_frontier = PresentationIdentityFrontier::from_counters(0, 1, 0);
    document.binding_hash = binding_hash(
        document.document_id,
        document.generation,
        document.presentation_identity_frontier,
        &document.workspace,
        &document.external_item_keys,
        &document.viewport_placements,
    )
    .expect("invalid frontier fixture remains canonically encodable");

    assert!(matches!(
        document.restore(|_, _| true),
        Err(
            DockspaceDocumentRestoreError::SurfaceIdentityFrontierBehind {
                frontier: 0,
                live: 1,
            }
        )
    ));
}
