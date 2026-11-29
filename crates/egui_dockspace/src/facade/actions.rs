//! Application actions and close decisions enter the existing session.

use super::Dockspace;
use crate::error_detail::DockspaceErrorSource;
use crate::{
    DockspaceActionResult, DockspaceCloseItem, DockspaceCloseRequestResult,
    DockspaceCloseResolution, DockspaceCloseResult, DockspaceError, DockspaceMutation,
    DockspaceResponse,
};
use dockspace::close::{
    CloseDecision, CloseDecisionToken, CloseRequestId, DeferredCloseDecision, DeferredCloseToken,
};
use dockspace::model::{
    DockAnchor, DockMoveSource, DockMoveTarget, DockPlacement, DockspaceActionRejection, ItemId,
    PreparedDockAction, PreparedTab, PreparedTabsGroup, RootId, SurfaceId, TabKey,
};
use dockspace::runtime::{
    HostFrameReport, HostInputOutcome, close::PreparedCloseRequest, paint::SurfaceUnavailableReason,
};

impl Dockspace {
    /// Prepares a revision-bound selection action.
    pub const fn prepare_select_item(&self, item: ItemId) -> PreparedDockAction {
        self.session.prepare_select_item(item)
    }

    /// Prepares a revision-bound visibility change, retaining the item's layout.
    pub const fn prepare_set_item_visibility(
        &self,
        item: ItemId,
        visible: bool,
    ) -> PreparedDockAction {
        self.session.prepare_set_item_visibility(item, visible)
    }

    /// Prepares a revision-bound open action.
    pub const fn prepare_open_item(
        &self,
        item: ItemId,
        placement: DockPlacement,
    ) -> PreparedDockAction {
        self.session.prepare_open_item(item, placement)
    }

    /// Prepares a revision-bound move using the renderer-neutral source and target model.
    ///
    /// Captured tabs and groups retain their original session and revision.
    pub fn prepare_move(
        &self,
        source: DockMoveSource,
        target: DockMoveTarget,
    ) -> PreparedDockAction {
        self.session.prepare_move(source, target)
    }

    /// Captures one direct tab, including a complete nested layout, at this revision.
    ///
    /// Returns `None` when the key is not a current direct child of a tabs node.
    /// Preparing a move from this capture never refreshes its session or revision.
    pub fn capture_tab(&self, key: TabKey) -> Option<PreparedTab> {
        self.session.capture_tab(key)
    }

    /// Prepares a revision-bound item docking action.
    pub fn prepare_dock_item(&self, item: ItemId, placement: DockPlacement) -> PreparedDockAction {
        self.session.prepare_dock_item(item, placement)
    }

    /// Captures an exact nonempty tabs group without exposing runtime node identities.
    ///
    /// Membership, order, selection, session and version remain bound to this
    /// capture even if its anchor subsequently moves.
    ///
    /// # Errors
    ///
    /// Returns a stable rejection when the anchor is absent or its group is empty.
    pub fn capture_tabs_group(
        &self,
        anchor: DockAnchor,
    ) -> Result<PreparedTabsGroup, DockspaceActionRejection> {
        self.session.capture_tabs_group(anchor)
    }

    /// Prepares one atomic docking action from a previously captured tabs group.
    ///
    /// Preparing again preserves the capture's original session and version.
    pub fn prepare_dock_tabs(
        &self,
        group: PreparedTabsGroup,
        placement: DockPlacement,
    ) -> PreparedDockAction {
        self.session.prepare_dock_tabs(group, placement)
    }

    /// Prepares a revision-bound complete-root docking action.
    pub fn prepare_dock_root(&self, root: RootId, placement: DockPlacement) -> PreparedDockAction {
        self.session.prepare_dock_root(root, placement)
    }

    /// Prepares a revision-bound complete-root Dock Back action.
    pub const fn prepare_dock_root_back(&self, root: RootId) -> PreparedDockAction {
        self.session.prepare_dock_root_back(root)
    }

    /// Prepares a revision-bound action that moves one item into contained floating content.
    pub fn prepare_float_item(&self, item: ItemId, surface: SurfaceId) -> PreparedDockAction {
        self.session.prepare_float_item(item, surface)
    }

    /// Prepares one captured tabs group for contained floating as an atomic payload.
    pub fn prepare_float_tabs(
        &self,
        group: PreparedTabsGroup,
        surface: SurfaceId,
    ) -> PreparedDockAction {
        self.session.prepare_float_tabs(group, surface)
    }

    /// Prepares a revision-bound contained raise addressed by item identity.
    pub const fn prepare_raise_contained(&self, item: ItemId) -> PreparedDockAction {
        self.session.prepare_raise_contained(item)
    }

    /// Prepares a revision-bound contained bring-into-view action.
    pub const fn prepare_bring_contained_into_view(&self, item: ItemId) -> PreparedDockAction {
        self.session.prepare_bring_contained_into_view(item)
    }

    /// Prepares a revision-bound item close request.
    pub const fn prepare_close_item(&self, item: ItemId) -> PreparedCloseRequest {
        self.session.prepare_close_item(item)
    }

    /// Prepares a revision-bound complete-root close request.
    pub const fn prepare_close_root(&self, root: RootId) -> PreparedCloseRequest {
        self.session.prepare_close_root(root)
    }

    /// Prepares an atomic close without refreshing the captured group's session or version.
    pub fn prepare_close_tabs(&self, group: PreparedTabsGroup) -> PreparedCloseRequest {
        self.session.prepare_close_tabs(group)
    }

    /// Submits one core-issued product action against its source revision.
    ///
    /// A successful publication can still return a rejected or stale action.
    /// Inspect [`DockspaceActionResult::status`] before reporting application success.
    ///
    /// # Errors
    ///
    /// Returns an error when the action belongs to another session or the atomic
    /// host frame cannot be committed. Product rejection and stale revisions
    /// are returned as [`crate::DockspaceActionStatus`] inside the successful result.
    pub fn submit_prepared_action(
        &mut self,
        prepared: PreparedDockAction,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        let submitted = frame
            .submit_prepared_action(prepared)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        DockspaceActionResult::from_runtime_report(&report, submitted)
            .ok_or(DockspaceErrorSource::ApplicationOutcomeUnavailable {
                operation: "product action",
            })
            .map_err(Into::into)
    }

    /// Selects one currently open item against the current revision.
    ///
    /// Inspect [`DockspaceActionResult::status`] for the product outcome.
    ///
    /// # Errors
    ///
    /// Returns an error when the selection cannot be reduced atomically.
    pub fn select_item(&mut self, item: ItemId) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_select_item(item))
    }

    /// Shows or hides an owned item while retaining its tab order and layout.
    ///
    /// Showing does not request focus. Inspect [`DockspaceActionResult::status`]
    /// for policy rejection, missing items and native lifecycle conflicts.
    ///
    /// # Errors
    ///
    /// Returns an error when the change cannot be published atomically.
    pub fn set_item_visibility(
        &mut self,
        item: ItemId,
        visible: bool,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_set_item_visibility(item, visible))
    }

    /// Opens one item at a stable placement against the current revision.
    ///
    /// New content becomes selected and requests pane focus. Existing content
    /// keeps its location, selection and focus without another request.
    ///
    /// Inspect [`DockspaceActionResult::status`] for placement or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error when the action cannot be published atomically.
    pub fn open_item(
        &mut self,
        item: ItemId,
        placement: DockPlacement,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_open_item(item, placement))
    }

    /// Docks one item at a stable placement against the current revision.
    ///
    /// Inspect [`DockspaceActionResult::status`] for placement or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error when the action cannot be published atomically.
    pub fn dock_item(
        &mut self,
        item: ItemId,
        placement: DockPlacement,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_dock_item(item, placement))
    }

    /// Moves a node using the explicit source, target, and insertion policy.
    ///
    /// Items and roots use the current revision. Tab and group captures keep
    /// their original session and revision. Inspect [`DockspaceActionResult::status`]
    /// for rejection, stale capture, or a move awaiting native presentation.
    ///
    /// # Errors
    ///
    /// Returns an error for a foreign capture or when the action cannot publish.
    pub fn move_node(
        &mut self,
        source: DockMoveSource,
        target: DockMoveTarget,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_move(source, target))
    }

    /// Docks a captured complete tabs group without refreshing its source authority.
    ///
    /// Inspect [`DockspaceActionResult::status`] for stale capture or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error for a foreign capture or when the action cannot be published.
    pub fn dock_tabs(
        &mut self,
        group: PreparedTabsGroup,
        placement: DockPlacement,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_dock_tabs(group, placement))
    }

    /// Docks one complete root at a stable placement against the current revision.
    ///
    /// Inspect [`DockspaceActionResult::status`] for placement or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error when the action cannot be published atomically.
    pub fn dock_root(
        &mut self,
        root: RootId,
        placement: DockPlacement,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_dock_root(root, placement))
    }

    /// Returns a complete floating root to its current docking destination.
    ///
    /// Inspect [`DockspaceActionResult::status`] for the product outcome.
    ///
    /// # Errors
    ///
    /// Returns an error when the revision-bound action cannot be committed.
    pub fn dock_root_back(
        &mut self,
        root: RootId,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_dock_root_back(root))
    }

    /// Moves one open item into a contained presentation on an existing surface.
    ///
    /// A complete singleton root preserves its root identity. Moving one item out
    /// of a larger root allocates a fresh root and contained-presentation identity.
    ///
    /// Inspect [`DockspaceActionResult::status`] for unavailable content or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error when the action cannot be published atomically.
    pub fn float_item(
        &mut self,
        item: ItemId,
        surface: SurfaceId,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_float_item(item, surface))
    }

    /// Floats a captured complete tabs group while preserving its order and selection.
    ///
    /// The capture retains its original session and version. Inspect
    /// [`DockspaceActionResult::status`] for stale capture or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error for a foreign capture or when the action cannot be published.
    pub fn float_tabs(
        &mut self,
        group: PreparedTabsGroup,
        surface: SurfaceId,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_float_tabs(group, surface))
    }

    /// Raises the contained presentation owning one item to the front.
    ///
    /// Inspect [`DockspaceActionResult::status`] for unavailable content or policy rejection.
    ///
    /// # Errors
    ///
    /// Returns an error when the action cannot be published atomically.
    pub fn raise_contained(
        &mut self,
        item: ItemId,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_raise_contained(item))
    }

    /// Clamps the contained presentation owning one item into current visible bounds.
    ///
    /// Passive resize and minimum-size changes preserve durable geometry. This
    /// explicit action is the product boundary which may commit a clamped rectangle.
    ///
    /// Inspect [`DockspaceActionResult::status`] for the product outcome.
    ///
    /// # Errors
    ///
    /// Returns an error when the atomic action frame cannot be committed.
    pub fn bring_contained_into_view(
        &mut self,
        item: ItemId,
    ) -> Result<DockspaceActionResult, DockspaceError> {
        self.submit_prepared_action(self.prepare_bring_contained_into_view(item))
    }

    /// Submits one session- and revision-bound programmatic close request.
    ///
    /// # Errors
    ///
    /// Returns an error when the request belongs to another session or the
    /// atomic host frame cannot be committed. Stale targets and policy
    /// rejections are returned in [`DockspaceCloseRequestResult`].
    pub fn submit_prepared_close_request(
        &mut self,
        prepared: PreparedCloseRequest,
    ) -> Result<DockspaceCloseRequestResult, DockspaceError> {
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        let submitted = frame
            .submit_prepared_close_request(prepared)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        DockspaceCloseRequestResult::from_runtime_report(&report, submitted)
            .ok_or(DockspaceErrorSource::ApplicationOutcomeUnavailable {
                operation: "close request",
            })
            .map_err(Into::into)
    }

    /// Opens or reuses one atomic close plan for an exact captured tabs group.
    ///
    /// # Errors
    ///
    /// Returns an error for a foreign capture or when the request cannot be published.
    pub fn request_close_tabs(
        &mut self,
        group: PreparedTabsGroup,
    ) -> Result<DockspaceCloseRequestResult, DockspaceError> {
        self.submit_prepared_close_request(self.prepare_close_tabs(group))
    }

    /// Opens or reuses one close plan for an item at the current revision.
    ///
    /// # Errors
    ///
    /// Returns an error when the atomic request frame cannot be committed.
    pub fn request_close_item(
        &mut self,
        item: ItemId,
    ) -> Result<DockspaceCloseRequestResult, DockspaceError> {
        self.submit_prepared_close_request(self.prepare_close_item(item))
    }

    /// Opens or reuses one close plan for a complete root at the current revision.
    ///
    /// # Errors
    ///
    /// Returns an error when the atomic request frame cannot be committed.
    pub fn request_close_root(
        &mut self,
        root: RootId,
    ) -> Result<DockspaceCloseRequestResult, DockspaceError> {
        self.submit_prepared_close_request(self.prepare_close_root(root))
    }

    /// Allows all pending initial decisions on newly opened requests in `response`.
    ///
    /// Decisions publish together in one host frame. See
    /// [`Self::decide_pending_closes`] for application-specific decisions.
    ///
    /// # Errors
    ///
    /// Returns an error if the decision frame cannot commit.
    pub fn allow_pending_closes(
        &mut self,
        response: &DockspaceResponse,
    ) -> Result<DockspaceMutation, DockspaceError> {
        let report = self.submit_pending_close_decisions(response, |_| CloseDecision::Allow)?;
        Ok(report.as_ref().map_or_else(
            || DockspaceMutation::unchanged(self.version()),
            DockspaceMutation::from_runtime_report,
        ))
    }

    /// Decides pending initial close tokens from newly opened requests in `response`.
    ///
    /// Reused requests and tokens that are no longer pending are skipped. `decide`
    /// runs in request and item order and stops visiting a plan on the first veto.
    /// Decisions publish together. Start work that depends on a decision after
    /// this method returns successfully. Returned resolutions include any
    /// continuations issued for [`Self::resolve_deferred_close`]. The mutation
    /// reports the topology changes that actually committed.
    ///
    /// # Errors
    ///
    /// Returns an error if the decision frame cannot commit.
    pub fn decide_pending_closes(
        &mut self,
        response: &DockspaceResponse,
        decide: impl FnMut(DockspaceCloseItem) -> CloseDecision,
    ) -> Result<(DockspaceMutation, Vec<DockspaceCloseResolution>), DockspaceError> {
        let Some(report) = self.submit_pending_close_decisions(response, decide)? else {
            return Ok((DockspaceMutation::unchanged(self.version()), Vec::new()));
        };
        let resolutions = report
            .inputs()
            .iter()
            .filter_map(|input| match input {
                HostInputOutcome::CloseDecisionProcessed { resolution, .. } => Some(*resolution),
                _ => None,
            })
            .collect();
        Ok((DockspaceMutation::from_runtime_report(&report), resolutions))
    }

    fn submit_pending_close_decisions(
        &mut self,
        response: &DockspaceResponse,
        mut decide: impl FnMut(DockspaceCloseItem) -> CloseDecision,
    ) -> Result<Option<HostFrameReport>, DockspaceError> {
        let mut requests = response
            .close_request_events()
            .iter()
            .filter(|request| !request.reused())
            .map(|request| request.plan().request())
            .peekable();
        if requests.peek().is_none() {
            return Ok(None);
        }

        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        let mut submitted = false;
        for request in requests {
            let pending = frame.pending_close_decisions(request).collect::<Vec<_>>();
            for item in pending {
                let decision = decide(item);
                frame
                    .resolve_close(request, item.token(), decision)
                    .map_err(DockspaceError::from_detail)?;
                submitted = true;
                if decision == CloseDecision::Veto {
                    break;
                }
            }
        }
        if !submitted {
            return Ok(None);
        }

        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        frame
            .commit()
            .map(Some)
            .map_err(DockspaceError::from_detail)
    }

    /// Resolves one initial pane-close decision.
    ///
    /// # Errors
    ///
    /// Returns an error when the token cannot be submitted or the atomic host
    /// frame cannot be committed.
    pub fn resolve_close(
        &mut self,
        request: CloseRequestId,
        token: CloseDecisionToken,
        decision: CloseDecision,
    ) -> Result<DockspaceCloseResult, DockspaceError> {
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        let submitted = frame
            .resolve_close(request, token, decision)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        DockspaceCloseResult::from_runtime_report(&report, submitted)
            .ok_or(DockspaceErrorSource::ApplicationOutcomeUnavailable {
                operation: "close decision",
            })
            .map_err(Into::into)
    }

    /// Resolves one deferred pane-close continuation.
    ///
    /// # Errors
    ///
    /// Returns an error when the continuation cannot be submitted or the atomic
    /// host frame cannot be committed.
    pub fn resolve_deferred_close(
        &mut self,
        request: CloseRequestId,
        token: DeferredCloseToken,
        decision: DeferredCloseDecision,
    ) -> Result<DockspaceCloseResult, DockspaceError> {
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        let submitted = frame
            .continue_deferred_close(request, token, decision)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        DockspaceCloseResult::from_runtime_report(&report, submitted)
            .ok_or(DockspaceErrorSource::ApplicationOutcomeUnavailable {
                operation: "deferred close decision",
            })
            .map_err(Into::into)
    }
}
