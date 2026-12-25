//! Committed layout snapshots, atomic resets, and durable documents.

use super::multiview::{pop_out_surfaces, surface_title};
use super::{Dockspace, RevisionChanges};
use crate::error::DockError;
use crate::events::DockEffect;
#[cfg(feature = "motion")]
use crate::layout::MotionTracker;
use crate::model::DockLayout;
#[cfg(doc)]
use crate::model::ZoomTarget;
#[cfg(feature = "serde")]
use crate::persistence::{DockDocument, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
use crate::tree::WorkspaceTree;

impl Dockspace {
    /// Exports the committed logical layout, using pre-gesture geometry during a resize.
    ///
    /// Transient interaction states — active drag gestures, active resize gestures, and temporary
    /// [`ZoomTarget`] maximization — are intentionally excluded from the returned durable [`DockLayout`].
    #[must_use]
    pub fn to_layout(&self) -> DockLayout {
        self.committed_tree().to_layout()
    }

    /// Replaces the workspace layout atomically, cancelling active gestures and pending closes,
    /// preserving monotonic node IDs, and emitting minimal diff effects for durable pop-out surfaces.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        self.detach_aborted_transaction();
        if layout
            .surfaces
            .first()
            .is_none_or(|s| s.id != self.tree.primary_surface)
        {
            return Err(DockError::InvalidLayout(
                "primary surface id does not match workspace main surface",
            ));
        }
        let new_tree = WorkspaceTree::from_layout_with_counters(
            layout,
            self.tree.next_id(),
            self.tree.next_item_gen(),
        )?;
        self.reset_generation = self
            .reset_generation
            .checked_add(1)
            .ok_or(DockError::InvalidLayout("reset generation exhausted"))?;
        // Pending window lifecycle commands still describe the base of the reset diff.
        self.effects.retain(|effect| {
            matches!(
                effect,
                DockEffect::OpenSurface { .. }
                    | DockEffect::CloseSurface { .. }
                    | DockEffect::UpdateSurfacePlacement { .. }
                    | DockEffect::UpdateSurfaceTitle { .. }
            )
        });
        // Gesture cancellation exclusively closes any active provisional ghost surface once.
        self.bump_gesture_generation();
        self.cancel_all_gestures();
        self.last_surface_bounds.clear();
        self.last_floating_title_heights.clear();
        self.last_surface_floating_title_heights.clear();
        self.close.clear();
        #[cfg(feature = "motion")]
        {
            self.motion = MotionTracker::default();
        }
        let old_tree = std::mem::replace(&mut self.tree, new_tree);
        self.bump_revision(RevisionChanges::structural(&old_tree, &self.tree));

        for sid in pop_out_surfaces(&old_tree).map(|(sid, _, _)| sid) {
            if !self.tree.surfaces.contains_key(&sid) {
                self.effects.push(DockEffect::CloseSurface { surface: sid });
            }
        }
        for (sid, placement, title) in pop_out_surfaces(&self.tree) {
            if let Some(old_surface) = old_tree.surfaces.get(&sid) {
                if let Some(next_placement) = placement
                    && old_surface.viewport_placement != Some(next_placement)
                {
                    self.effects.push(DockEffect::UpdateSurfacePlacement {
                        surface: sid,
                        placement: next_placement,
                    });
                }
                if surface_title(&old_tree, old_surface) != title {
                    self.effects.push(DockEffect::UpdateSurfaceTitle {
                        surface: sid,
                        title: title.map(str::to_owned),
                    });
                }
            } else {
                self.effects.push(DockEffect::OpenSurface {
                    surface: sid,
                    placement,
                    title: title.map(str::to_owned),
                });
            }
        }
        Ok(())
    }

    /// Captures a durable [`DockDocument`] using external item keys in `keys`.
    #[cfg(feature = "serde")]
    pub fn save_document(
        &self,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<DockDocument, DockError> {
        DockDocument::from_layout(&self.to_layout(), keys, app_version)
    }

    /// Restores a [`DockDocument`], updating `keys` atomically only on success and returning a [`RestoreReport`].
    #[cfg(feature = "serde")]
    pub fn load_document(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        is_known: impl FnMut(&crate::persistence::ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        self.load_document_with_policy(document, keys, UnknownKeyPolicy::KeepVisible, is_known)
    }

    /// Restores and rebases the listed surfaces before committing the layout and key bindings.
    /// Unlisted surfaces retain their saved geometry.
    #[cfg(feature = "serde")]
    pub fn load_document_rebased(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        work_rects: &std::collections::BTreeMap<crate::SurfaceId, crate::LogicalRect>,
        mode: crate::FloatingRebaseMode,
        is_known: impl FnMut(&crate::persistence::ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        let mut staged_keys = keys.clone();
        let (mut layout, report) = document.into_layout(&mut staged_keys, is_known)?;
        for (&surface, &bounds) in work_rects {
            layout.rebase_floating_bounds(surface, bounds, bounds, mode, &self.config)?;
        }
        self.reset_layout(layout)?;
        self.last_surface_bounds.clone_from(work_rects);
        *keys = staged_keys;
        Ok(report)
    }

    /// Restores a [`DockDocument`] with an explicit [`UnknownKeyPolicy`], leaving `keys` untouched if restoration fails.
    #[cfg(feature = "serde")]
    pub fn load_document_with_policy(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        unknown_policy: UnknownKeyPolicy,
        is_known: impl FnMut(&crate::persistence::ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        let mut staged_keys = keys.clone();
        let (layout, report) =
            document.into_layout_with_policy(&mut staged_keys, unknown_policy, is_known)?;
        self.reset_layout(layout)?;
        *keys = staged_keys;
        Ok(report)
    }
}
