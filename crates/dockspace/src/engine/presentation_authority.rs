//! Presentation requirements, scene authority, and output reconciliation.

mod continuation;
mod contributions;
mod interaction;
mod promotions;
mod requirements;

use super::presentation_roster::PresentationAllocationIssuer;
use super::*;

#[cfg(test)]
mod snapshot_tests;

/// Sole owner of renderer-neutral presentation state for one engine domain.
///
/// Keeping the manifest, transient tab-strip state, compiled scene, and
/// presentation ledger together prevents callers from publishing one of these
/// authorities without advancing the others through the engine reducer.
#[derive(Debug, Clone)]
pub(super) struct PresentationAuthorityState {
    /// Non-rollbackable attempt and output allocation shared by all candidates.
    allocation_issuer: Arc<PresentationAllocationIssuer>,
    pub(super) presentation_config: DockPresentationConfig,
    pub(super) presentation_config_revision: PresentationConfigRevision,
    pub(super) presentation_requirements: SceneRequirementManifest,
    /// Weak provenance of the index and live semantic snapshots; never retains
    /// an old complete workspace. Prospective native snapshots are separate inputs.
    workspace_index_source: std::sync::Weak<Workspace>,
    pub(super) tab_strip_states: TabStripStateStore,
    pub(super) surface_semantic_snapshots: BTreeMap<crate::ids::SurfaceId, SurfaceSemanticSnapshot>,
    /// Current per-surface revisions. Changed/new surfaces use the existing
    /// aggregate requirement revision, so reattachment needs no history map.
    pub(super) surface_requirement_revisions:
        BTreeMap<crate::ids::SurfaceId, SurfaceRequirementRevision>,
    pub(super) scene: SurfaceSceneSet,
    pub(super) presentation: PresentationLedger,
    pub(super) last_presentation_output_serial: PresentationOutputSerial,
    pub(super) selection_rebind: Option<SelectionRebind>,
    #[cfg(feature = "motion")]
    pub(super) motion: super::layout_motion::LayoutMotionState,
}

/// A canonical Select preserves structural inventories; geometry still needs current input checks.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SelectionRebind {
    pub(super) surface: SurfaceId,
    pub(super) bar: crate::presentation::scene::TabBarSceneId,
    pub(super) version: WorkspaceVersion,
    pub(super) coordinates: SurfaceCoordinateCapture,
    pub(super) plan: Arc<PresentationPlan>,
}

impl PartialEq for PresentationAuthorityState {
    fn eq(&self, other: &Self) -> bool {
        // Reuse preparation and index provenance are not published semantic authority.
        let Self {
            allocation_issuer,
            presentation_config,
            presentation_config_revision,
            presentation_requirements,
            workspace_index_source: _,
            tab_strip_states,
            surface_semantic_snapshots,
            surface_requirement_revisions,
            scene,
            presentation,
            last_presentation_output_serial,
            selection_rebind: _,
            #[cfg(feature = "motion")]
                motion: _,
        } = self;
        let Self {
            allocation_issuer: other_allocation_issuer,
            presentation_config: other_presentation_config,
            presentation_config_revision: other_presentation_config_revision,
            presentation_requirements: other_presentation_requirements,
            workspace_index_source: _,
            tab_strip_states: other_tab_strip_states,
            surface_semantic_snapshots: other_surface_semantic_snapshots,
            surface_requirement_revisions: other_surface_requirement_revisions,
            scene: other_scene,
            presentation: other_presentation,
            last_presentation_output_serial: other_last_presentation_output_serial,
            selection_rebind: _,
            #[cfg(feature = "motion")]
                motion: _,
        } = other;
        let motion_matches = {
            #[cfg(feature = "motion")]
            {
                self.motion == other.motion
            }
            #[cfg(not(feature = "motion"))]
            {
                true
            }
        };
        motion_matches
            && allocation_issuer == other_allocation_issuer
            && presentation_config == other_presentation_config
            && presentation_config_revision == other_presentation_config_revision
            && presentation_requirements == other_presentation_requirements
            && tab_strip_states == other_tab_strip_states
            && surface_semantic_snapshots == other_surface_semantic_snapshots
            && surface_requirement_revisions == other_surface_requirement_revisions
            && scene == other_scene
            && presentation == other_presentation
            && last_presentation_output_serial == other_last_presentation_output_serial
    }
}

impl PresentationAuthorityState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        authority_domain: EngineAuthorityDomainId,
        workspace_index_source: &Arc<Workspace>,
        presentation_config: DockPresentationConfig,
        presentation_config_revision: PresentationConfigRevision,
        presentation_requirements: SceneRequirementManifest,
        tab_strip_states: TabStripStateStore,
        surface_semantic_snapshots: BTreeMap<crate::ids::SurfaceId, SurfaceSemanticSnapshot>,
        surface_requirement_revisions: BTreeMap<crate::ids::SurfaceId, SurfaceRequirementRevision>,
        scene: SurfaceSceneSet,
        presentation: PresentationLedger,
    ) -> Self {
        Self {
            allocation_issuer: Arc::new(PresentationAllocationIssuer::new(authority_domain)),
            presentation_config,
            presentation_config_revision,
            presentation_requirements,
            workspace_index_source: Arc::downgrade(workspace_index_source),
            tab_strip_states,
            surface_semantic_snapshots,
            surface_requirement_revisions,
            scene,
            presentation,
            last_presentation_output_serial: PresentationOutputSerial::default(),
            selection_rebind: None,
            #[cfg(feature = "motion")]
            motion: Default::default(),
        }
    }

    pub(super) fn workspace_index_for(
        &self,
        workspace: &Arc<Workspace>,
        version: WorkspaceVersion,
    ) -> Option<&crate::graph::workspace::WorkspaceIndex> {
        let index = self.presentation_requirements.workspace_index();
        // A new publication or Arc::make_mut dissociates this allocation even
        // before its revision advances. A miss must retain live validation.
        (self
            .workspace_index_source
            .ptr_eq(&Arc::downgrade(workspace))
            && index.version() == version)
            .then_some(index)
    }

    fn surface_semantic_snapshots_for(
        &self,
        workspace: &Arc<Workspace>,
        version: WorkspaceVersion,
    ) -> Option<BTreeMap<SurfaceId, SurfaceSemanticSnapshot>> {
        self.workspace_index_for(workspace, version)?;
        // The owner publishes these snapshots with the indexed allocation.
        // Exclude prospective native surfaces: their provenance must still be
        // checked against the current saga before they join the live roster.
        workspace
            .surfaces()
            .map(|(surface, _)| {
                self.surface_semantic_snapshots
                    .get(&surface)
                    .cloned()
                    .map(|snapshot| (surface, snapshot))
            })
            .collect()
    }

    pub(super) fn issue_host_presentation_attempt(
        &self,
    ) -> Result<HostPresentationAttemptId, CoreHostFrameError> {
        self.allocation_issuer.issue()
    }

    pub(super) fn issue_scene_output(&self) -> Result<PresentationOutputSerial, EngineError> {
        self.allocation_issuer.issue_output()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SurfaceSemanticSnapshot {
    main: Option<NodeFingerprint>,
    contained: Vec<ContainedSemanticSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ContainedSemanticSnapshot {
    floating: crate::ids::FloatingPresentationId,
    root: NodeFingerprint,
    rect_bits: [u64; 4],
}

#[derive(Debug, Error)]
pub(super) enum PresentationRequirementFailure {
    #[error("aggregate requirement revision is exhausted")]
    RequirementRevisionExhausted,
    #[error("presentation requirement invariant failed: {0}")]
    Invariant(String),
    #[error(transparent)]
    Scene(#[from] SceneBuildError),
}
