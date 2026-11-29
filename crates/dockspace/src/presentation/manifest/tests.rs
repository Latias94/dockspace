use super::*;
use crate::geometry::LogicalSize;
use crate::ids::{WorkspaceEpoch, WorkspaceRevision};
use crate::policy::{TabBarInteraction, TabBarPolicy, TabBarVisibility};
use crate::presentation::tab_strip::{PopupRoutingRevision, TabListMenuSessionId};
use slotmap::SlotMap;

fn version(epoch: u64, revision: u64) -> WorkspaceVersion {
    WorkspaceVersion::new(WorkspaceEpoch::new(epoch), WorkspaceRevision::new(revision))
}

fn authority_domain() -> EngineAuthorityDomainId {
    EngineAuthorityDomainId::new_for_test(1)
}

fn keys() -> (
    SurfaceMeasurementTicket,
    PaneSizingKey,
    TabIntrinsicKey,
    TabStripKey,
) {
    let mut nodes = SlotMap::with_key();
    let tabs = nodes.insert(());
    let surface = SurfaceId::new(1);
    let root = RootId::new(2);
    let tab = TabSceneId {
        root,
        tabs,
        tab: (ItemId::new(3)).into(),
    };
    (
        SurfaceMeasurementTicket::new(
            authority_domain(),
            WorkspaceEpoch::new(4),
            PresentationConfigRevision::new(6),
            PolicyRevision::new(7),
            SurfaceRequirementRevision::new(8),
            surface,
        ),
        PaneSizingKey::new(root, tab.tab.item().unwrap()),
        TabIntrinsicKey::new(surface, tab),
        TabStripKey::new(surface, TabBarSceneId { root, tabs }),
    )
}

fn requirements() -> SurfaceRequirements {
    let (ticket, pane, tab, strip) = keys();
    SurfaceRequirements::new(
        ticket,
        BTreeSet::from([pane]),
        BTreeSet::from([tab]),
        BTreeSet::from([strip]),
        BTreeMap::new(),
    )
    .expect("fixture requirements should be coherent")
}

fn active_requirements(interaction: TabBarInteraction) -> SurfaceRequirements {
    let (ticket, _, _, strip) = keys();
    let bar = strip.bar();
    SurfaceRequirements::new(
        ticket,
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::from([strip]),
        BTreeMap::from([(
            bar,
            TabBarRequirement::new(
                bar,
                TabBarPolicy::new(TabBarVisibility::Visible, interaction),
                BTreeMap::new(),
            ),
        )]),
    )
    .expect("active popup requirements should be coherent")
}

fn active_popup(owner: TabStripStateKey) -> PopupPlaneRequirement {
    PopupPlaneRequirement::Active {
        revision: PopupRoutingRevision::default(),
        session: TabListMenuSessionId::new_for_test(owner, 1),
        owner,
    }
}

fn manifest_with_popup(
    requirements: SurfaceRequirements,
    popup: PopupPlaneRequirement,
) -> Result<SceneRequirementManifest, ManifestBuildError> {
    let ticket = requirements.ticket();
    SceneRequirementDraft::new_for_test(
        ticket.authority_domain(),
        version(4, 5),
        ticket.config(),
        ticket.policy(),
        RequirementRevision::new(9),
        BTreeMap::from([(ticket.surface(), requirements)]),
    )
    .and_then(|draft| draft.finalize(popup))
}

fn manifest() -> SceneRequirementManifest {
    let requirements = requirements();
    let ticket = requirements.ticket();
    SceneRequirementDraft::new_for_test(
        ticket.authority_domain(),
        version(4, 5),
        ticket.config(),
        ticket.policy(),
        RequirementRevision::new(9),
        BTreeMap::from([(ticket.surface(), requirements)]),
    )
    .and_then(|draft| draft.finalize(PopupPlaneRequirement::default()))
    .expect("fixture manifest should be coherent")
}

#[test]
fn cloned_manifests_share_frozen_requirements_and_isolate_popup_rewrites() {
    let requirements = active_requirements(TabBarInteraction::Enabled);
    let ticket = requirements.ticket();
    let owner = TabStripStateKey::new(
        ticket.surface(),
        requirements.tab_strips().next().unwrap().bar(),
    );
    let original = manifest_with_popup(requirements, PopupPlaneRequirement::default()).unwrap();
    let retained = original.clone();
    assert!(
        std::ptr::eq(
            original.surface(ticket.surface()).unwrap(),
            retained.surface(ticket.surface()).unwrap(),
        ),
        "rollback candidates must share the same frozen requirement inventory"
    );

    let active = retained.with_popup(active_popup(owner));
    assert_eq!(original.popup(), PopupPlaneRequirement::default());
    assert_eq!(
        original
            .surface(ticket.surface())
            .unwrap()
            .popup_plane_bounds(),
        None
    );
    assert_eq!(active.popup(), active_popup(owner));
    assert_eq!(
        active
            .surface(ticket.surface())
            .unwrap()
            .popup_plane_bounds(),
        Some(PopupPlaneBoundsKey::new(ticket.surface()))
    );
    assert_eq!(original.surface(ticket.surface()).unwrap().ticket(), ticket);
    assert_eq!(active.surface(ticket.surface()).unwrap().ticket(), ticket);
}

#[test]
fn selection_retickets_only_its_surface_and_rejects_changed_effective_policy() {
    use crate::graph::{RootRecord, SurfacePresentation};
    use crate::policy::{DockPolicy, DockTargetRule, DockTargetRuleKey};

    let root = RootId::new(1);
    let other_root = RootId::new(2);
    let surface = SurfaceId::new(1);
    let other_surface = SurfaceId::new(2);
    let mut builder = Workspace::builder();
    let tabs = builder.insert_node(Node::tabs([ItemId::new(1), ItemId::new(2)]));
    let other = builder.insert_node(Node::tabs([ItemId::new(3)]));
    builder.set_root(root, RootRecord::new(tabs));
    builder.set_root(other_root, RootRecord::new(other));
    builder.set_surface(surface, SurfacePresentation::with_main(root));
    builder.set_surface(other_surface, SurfacePresentation::with_main(other_root));
    let workspace = builder.build().unwrap();
    let derive = |policy: &DockPolicySnapshot| {
        crate::presentation::compiler::derive_scene_requirement_draft(
            authority_domain(),
            &workspace,
            version(4, 5),
            PresentationConfigRevision::new(6),
            policy,
            RequirementRevision::new(9),
            &BTreeMap::from([
                (surface, SurfaceRequirementRevision::new(8)),
                (other_surface, SurfaceRequirementRevision::new(7)),
            ]),
        )
        .unwrap()
        .finalize(PopupPlaneRequirement::default())
        .unwrap()
    };
    let policy = DockPolicySnapshot::default();
    let original = derive(&policy);
    let mut changed = workspace.clone();
    let source = changed
        .capture_item_source(root, tabs, ItemId::new(2))
        .unwrap();
    crate::graph::transaction::WorkspaceTransaction::from_commands([
        crate::graph::command::WorkspaceCommand::Select {
            source: source
                .as_tab_source()
                .expect("the fixture item belongs directly to Tabs"),
        },
    ])
    .apply(&mut changed, &policy)
    .unwrap();
    let (affected, rebound) = original
        .after_selection(&changed, version(4, 6), &policy, root, tabs)
        .unwrap()
        .unwrap();
    assert_eq!(affected, surface);
    assert_eq!(rebound.workspace(), version(4, 6));
    assert_eq!(rebound.workspace_index().version(), version(4, 6));
    assert_eq!(rebound.revision(), RequirementRevision::new(10));
    assert_eq!(
        rebound
            .surface(surface)
            .unwrap()
            .ticket()
            .surface_requirement(),
        SurfaceRequirementRevision::new(10),
    );
    assert_eq!(
        original.surface(other_surface).unwrap().ticket(),
        rebound.surface(other_surface).unwrap().ticket(),
    );
    let old = original.surface(surface).unwrap();
    let new = rebound.surface(surface).unwrap();
    assert_eq!(new.pane_sizings().count(), 2);
    assert!(Arc::ptr_eq(&old.pane_sizings, &new.pane_sizings));
    assert!(Arc::ptr_eq(&old.tab_intrinsics, &new.tab_intrinsics));
    assert!(Arc::ptr_eq(&old.tab_strips, &new.tab_strips));
    assert!(Arc::ptr_eq(&old.tab_bars, &new.tab_bars));
    assert_eq!(original.workspace(), version(4, 5));

    let mut target_rule = DockTargetRule::new();
    target_rule.set_tab_bar(TabBarPolicy::new(
        TabBarVisibility::Hidden,
        TabBarInteraction::Enabled,
    ));
    let mut selective_policy = DockPolicy::new();
    selective_policy.set_target_rule(DockTargetRuleKey::Item(ItemId::new(2)), target_rule);
    let selective_policy = selective_policy.snapshot(policy.revision());
    let selective = derive(&selective_policy);
    assert!(
        selective
            .after_selection(&changed, version(4, 6), &selective_policy, root, tabs)
            .unwrap()
            .is_none()
    );
    let owner = TabStripStateKey::new(surface, TabBarSceneId { root, tabs });
    assert!(
        original
            .with_popup(active_popup(owner))
            .after_selection(&changed, version(4, 6), &policy, root, tabs)
            .unwrap()
            .is_none()
    );
}

#[test]
fn measurement_value_comparison_ignores_only_the_ticket() {
    let requirements = requirements();
    let original =
        SurfaceMeasurements::unavailable(&requirements, MeasurementUnavailableReason::Deferred);
    let mut reticketed = original.clone();
    reticketed.ticket.surface_requirement = SurfaceRequirementRevision::new(99);
    assert!(original.same_values(&reticketed));
    assert_ne!(original, reticketed);

    let mut changed = reticketed.clone();
    changed.bounds = None;
    assert!(!original.same_values(&changed));
    let mut changed = reticketed.clone();
    changed.popup_plane_bounds = Some((
        PopupPlaneBoundsKey::new(requirements.ticket().surface()),
        Measurement::Unavailable(MeasurementUnavailableReason::Deferred),
    ));
    assert!(!original.same_values(&changed));
    let mut changed = reticketed.clone();
    Arc::make_mut(&mut changed.pane_sizings).insert(
        requirements.pane_sizings().next().unwrap(),
        Measurement::Unavailable(MeasurementUnavailableReason::ContentUnavailable),
    );
    assert!(!original.same_values(&changed));
    let mut changed = reticketed.clone();
    Arc::make_mut(&mut changed.tab_intrinsics).clear();
    assert!(!original.same_values(&changed));
    let mut changed = reticketed;
    Arc::make_mut(&mut changed.tab_strips).clear();
    assert!(!original.same_values(&changed));
}

#[test]
fn final_manifest_rejects_orphan_popup_surface_and_tab_bar() {
    let requirements = active_requirements(TabBarInteraction::Enabled);
    let ticket = requirements.ticket();
    let live_bar = requirements
        .tab_strips()
        .next()
        .expect("fixture has one live strip")
        .bar();
    let orphan_surface = TabStripStateKey::new(SurfaceId::new(99), live_bar);
    assert_eq!(
        manifest_with_popup(requirements.clone(), active_popup(orphan_surface)),
        Err(ManifestBuildError::PopupOwnerSurfaceOutsideManifest {
            owner: orphan_surface,
        })
    );

    let orphan_bar = TabStripStateKey::new(
        ticket.surface(),
        TabBarSceneId {
            root: RootId::new(99),
            tabs: live_bar.tabs,
        },
    );
    assert_eq!(
        manifest_with_popup(requirements, active_popup(orphan_bar)),
        Err(ManifestBuildError::PopupOwnerTabStripUnavailable { owner: orphan_bar })
    );
}

#[test]
fn final_manifest_rejects_policy_disabled_popup_owner() {
    let requirements = active_requirements(TabBarInteraction::Disabled);
    let ticket = requirements.ticket();
    let owner = TabStripStateKey::new(
        ticket.surface(),
        requirements
            .tab_strips()
            .next()
            .expect("fixture has one live strip")
            .bar(),
    );
    assert_eq!(
        manifest_with_popup(requirements, active_popup(owner)),
        Err(ManifestBuildError::PopupOwnerInteractionDisabled { owner })
    );
}

#[test]
fn popup_plane_measurement_is_an_active_only_exact_requirement() {
    let active_seed = active_requirements(TabBarInteraction::Enabled);
    let ticket = active_seed.ticket();
    let owner = TabStripStateKey::new(
        ticket.surface(),
        active_seed
            .tab_strips()
            .next()
            .expect("fixture has one live strip")
            .bar(),
    );
    let manifest = manifest_with_popup(active_seed, active_popup(owner))
        .expect("active popup manifest should be coherent");
    let active_requirements = manifest
        .surface(ticket.surface())
        .expect("active owner surface should remain rostered");
    let popup_key = active_requirements
        .popup_plane_bounds()
        .expect("active popup requires an exact plane on every surface");
    assert_eq!(popup_key.surface(), ticket.surface());

    let mut contribution = SurfaceMeasurements::new(active_requirements.ticket());
    contribution
        .set_bounds(
            active_requirements.bounds(),
            Measurement::Measured(
                LogicalRect::new(20.0, 440.0, 600.0, 120.0).expect("layout bounds should be valid"),
            ),
        )
        .expect("layout bounds answer should be unique");
    for key in active_requirements.tab_strips() {
        contribution
            .insert_tab_strip(
                key,
                Measurement::Measured(
                    TabStripMetrics::new(0.0, 0.0).expect("strip metrics should be valid"),
                ),
            )
            .expect("strip answer should be unique");
    }
    assert!(matches!(
        active_requirements.validate(&contribution),
        Err(MeasurementValidationError::MissingPopupPlaneBounds)
    ));

    let popup_plane =
        LogicalRect::new(0.0, 0.0, 640.0, 600.0).expect("popup plane should be valid");
    contribution
        .set_popup_plane_bounds(popup_key, Measurement::Measured(popup_plane))
        .expect("popup-plane answer should be unique");
    let authoritative = active_requirements
        .validate(&contribution)
        .expect("complete exact set should validate")
        .require_authoritative()
        .expect("measured popup plane should be authoritative");
    assert_eq!(authoritative.popup_plane_bounds(), Some(popup_plane));

    let inactive = requirements();
    let mut unexpected = measured_contribution(&inactive);
    let actual = PopupPlaneBoundsKey::new(inactive.ticket().surface());
    unexpected
        .set_popup_plane_bounds(actual, Measurement::Measured(popup_plane))
        .expect("first extra answer should be accepted by the builder");
    assert!(matches!(
        inactive.validate(&unexpected),
        Err(MeasurementValidationError::UnexpectedPopupPlaneBounds {
            expected: None,
            actual: submitted,
        }) if submitted == actual
    ));
}

fn measured_contribution(requirements: &SurfaceRequirements) -> SurfaceMeasurements {
    let (_, pane, tab, strip) = keys();
    let mut contribution = SurfaceMeasurements::new(requirements.ticket());
    contribution
        .set_bounds(
            requirements.bounds(),
            Measurement::Measured(LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid bounds")),
        )
        .expect("single bounds answer");
    contribution
        .insert_pane_sizing(
            pane,
            Measurement::Measured((LogicalSize::new(80.0, 60.0).expect("valid minimum")).into()),
        )
        .expect("unique pane answer");
    contribution
        .insert_tab_intrinsic(
            tab,
            Measurement::Measured(TabIntrinsic::new(72.0).expect("valid intrinsic")),
        )
        .expect("unique tab answer");
    contribution
        .insert_tab_strip(
            strip,
            Measurement::Measured(TabStripMetrics::new(0.0, 20.0).expect("valid metrics")),
        )
        .expect("unique strip answer");
    contribution
}

#[test]
fn revisions_advance_without_wrapping() {
    assert_eq!(
        RequirementRevision::new(8).checked_next(),
        Some(RequirementRevision::new(9))
    );
    assert_eq!(RequirementRevision::new(u64::MAX).checked_next(), None);
    assert_eq!(
        SurfaceSceneRevision::new(10).checked_next(),
        Some(SurfaceSceneRevision::new(11))
    );
    assert_eq!(SurfaceSceneRevision::new(u64::MAX).checked_next(), None);
}

#[test]
fn exact_complete_contribution_becomes_authoritative() {
    let manifest = manifest();
    let requirements = manifest
        .surface(SurfaceId::new(1))
        .expect("fixture surface should exist");
    let contribution = measured_contribution(requirements);
    let accepted = manifest
        .validate_surface(&contribution)
        .expect("exact contribution should validate")
        .require_authoritative()
        .expect("all values are measured");

    assert_eq!(accepted.bounds().width().to_bits(), 800.0_f64.to_bits());
    assert!(accepted.pane_sizing(keys().1).is_some());
    assert!(
        accepted
            .measurements
            .measured_tab_intrinsic(keys().2)
            .is_some()
    );
    assert!(accepted.tab_strip(keys().3).is_some());
}

#[test]
fn a_retained_measurement_snapshot_is_independent_of_later_answers() {
    let requirements = requirements();
    let mut contribution = measured_contribution(&requirements);
    let retained = requirements
        .validate(&contribution)
        .unwrap()
        .require_authoritative()
        .unwrap()
        .snapshot();
    let (_, pane, _, _) = keys();
    let unexpected = PaneSizingKey::new(RootId::new(99), pane.item());
    contribution
        .insert_pane_sizing(
            unexpected,
            Measurement::Unavailable(MeasurementUnavailableReason::Deferred),
        )
        .unwrap();
    assert!(matches!(
        requirements.validate(&contribution),
        Err(MeasurementValidationError::UnexpectedPaneSizing { key }) if key == unexpected
    ));
    let accepted = requirements
        .validate(&retained)
        .unwrap()
        .require_authoritative()
        .unwrap();
    assert!(accepted.pane_sizing(pane).is_some());
    assert!(accepted.pane_sizing(unexpected).is_none());
}

#[test]
fn missing_and_unavailable_are_distinct() {
    let requirements = requirements();
    let mut missing = measured_contribution(&requirements);
    Arc::make_mut(&mut missing.tab_intrinsics).clear();
    assert!(matches!(
        requirements.validate(&missing),
        Err(MeasurementValidationError::MissingTabIntrinsic { key }) if key == keys().2
    ));

    let mut unavailable = measured_contribution(&requirements);
    Arc::make_mut(&mut unavailable.tab_intrinsics).insert(
        keys().2,
        Measurement::Unavailable(MeasurementUnavailableReason::TextMetricsUnavailable),
    );
    let validated = requirements
        .validate(&unavailable)
        .expect("unavailable is still an exact answer");
    assert!(matches!(
        validated.require_authoritative(),
        Err(MeasurementAuthorityError::TabIntrinsic { key, reason })
            if key == keys().2
                && reason == MeasurementUnavailableReason::TextMetricsUnavailable
    ));
}

#[test]
fn foreign_engine_ticket_fails_before_set_checks() {
    let requirements = requirements();
    let foreign_ticket = SurfaceMeasurementTicket::new(
        EngineAuthorityDomainId::new_for_test(2),
        WorkspaceEpoch::new(4),
        PresentationConfigRevision::new(6),
        PolicyRevision::new(7),
        SurfaceRequirementRevision::new(8),
        SurfaceId::new(1),
    );
    let foreign = SurfaceMeasurements::new(foreign_ticket);
    assert!(matches!(
        requirements.validate(&foreign),
        Err(MeasurementValidationError::AuthorityDomainMismatch { .. })
    ));
}

#[test]
fn missing_precedes_unexpected_in_stable_exact_set_order() {
    let requirements = requirements();
    let mut contribution = measured_contribution(&requirements);
    Arc::make_mut(&mut contribution.pane_sizings).clear();
    let (_, pane, _, _) = keys();
    let unexpected = PaneSizingKey::new(RootId::new(99), pane.item());
    Arc::make_mut(&mut contribution.pane_sizings).insert(
        unexpected,
        Measurement::Unavailable(MeasurementUnavailableReason::Deferred),
    );

    assert!(matches!(
        requirements.validate(&contribution),
        Err(MeasurementValidationError::MissingPaneSizing { key }) if key == pane
    ));
}

#[test]
fn unexpected_answer_is_rejected_by_the_exact_set_contract() {
    let requirements = requirements();
    let mut contribution = measured_contribution(&requirements);
    let (_, pane, _, _) = keys();
    let unexpected = PaneSizingKey::new(RootId::new(99), pane.item());
    Arc::make_mut(&mut contribution.pane_sizings).insert(
        unexpected,
        Measurement::Unavailable(MeasurementUnavailableReason::Deferred),
    );

    assert!(matches!(
        requirements.validate(&contribution),
        Err(MeasurementValidationError::UnexpectedPaneSizing { key })
            if key == unexpected
    ));
}

#[test]
fn duplicate_answers_are_rejected_without_silent_overwrite() {
    let requirements = requirements();
    let mut contribution = SurfaceMeasurements::new(requirements.ticket());
    let key = requirements.bounds();
    contribution
        .set_bounds(
            key,
            Measurement::Unavailable(MeasurementUnavailableReason::Deferred),
        )
        .expect("first answer should be accepted");
    assert_eq!(
        contribution.set_bounds(
            key,
            Measurement::Unavailable(MeasurementUnavailableReason::SurfaceUnavailable),
        ),
        Err(MeasurementSubmissionError::DuplicateSurfaceBounds)
    );
}

#[test]
fn requirement_construction_rejects_cross_surface_keys() {
    let (ticket, pane, tab, strip) = keys();
    let foreign = TabIntrinsicKey::new(SurfaceId::new(99), tab.tab());
    assert_eq!(
        SurfaceRequirements::new(
            ticket,
            BTreeSet::from([pane]),
            BTreeSet::from([foreign]),
            BTreeSet::from([strip]),
            BTreeMap::new(),
        ),
        Err(RequirementBuildError::TabIntrinsicSurfaceMismatch {
            expected: SurfaceId::new(1),
            actual: SurfaceId::new(99),
        })
    );
}

#[test]
fn manifest_rejects_a_surface_outside_its_exact_roster() {
    let manifest = manifest();
    let foreign_ticket = SurfaceMeasurementTicket::new(
        manifest.authority_domain(),
        manifest.workspace().epoch(),
        manifest.config(),
        manifest.policy(),
        SurfaceRequirementRevision::new(99),
        SurfaceId::new(99),
    );
    assert!(matches!(
        manifest.validate_surface(&SurfaceMeasurements::new(foreign_ticket)),
        Err(ManifestMeasurementError::SurfaceOutsideManifest { surface })
            if surface == SurfaceId::new(99)
    ));
}

#[test]
fn manifest_rejects_a_foreign_engine_ticket_for_an_existing_surface() {
    let manifest = manifest();
    let requirements = manifest
        .surface(SurfaceId::new(1))
        .expect("fixture surface should exist");
    let expected = requirements.ticket();
    let foreign_ticket = SurfaceMeasurementTicket::new(
        EngineAuthorityDomainId::new_for_test(2),
        expected.workspace_epoch(),
        expected.config(),
        expected.policy(),
        expected.surface_requirement(),
        expected.surface(),
    );

    assert!(matches!(
        manifest.validate_surface(&SurfaceMeasurements::new(foreign_ticket)),
        Err(ManifestMeasurementError::InvalidContribution {
            surface,
            source: MeasurementValidationError::AuthorityDomainMismatch { .. },
        }) if surface == SurfaceId::new(1)
    ));
}

#[test]
fn scalar_measurements_reject_non_finite_and_negative_values() {
    assert!(matches!(
        TabIntrinsic::new(f64::NAN),
        Err(MeasurementValueError::NonFinite { .. })
    ));
    assert!(matches!(
        TabStripMetrics::new(-1.0, 0.0),
        Err(MeasurementValueError::Negative { .. })
    ));
    for extent in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            TabStripControlMetric::new(extent, TabStripControlPlacement::ReservedTrailing,),
            Err(MeasurementValueError::NonFinite { .. })
        ));
    }
    assert!(matches!(
        TabStripControlMetric::new(0.0, TabStripControlPlacement::ReservedTrailing),
        Err(MeasurementValueError::NonPositive { .. })
    ));
    assert!(matches!(
        TabStripControlMetric::new(-1.0, TabStripControlPlacement::ReservedTrailing),
        Err(MeasurementValueError::NonPositive { .. })
    ));
}
