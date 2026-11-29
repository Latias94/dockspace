//! Native viewport, focus, destruction, and recovery runtime reduction.

use super::*;

mod close;
mod focus;
mod native_create;
mod observation;
mod recovery;

#[cfg(test)]
mod window_close_tests;

impl DockEngine {
    pub(super) fn capture_surface_item_source(
        workspace: &Workspace,
        surface: crate::ids::SurfaceId,
        item: crate::ids::ItemId,
    ) -> Option<crate::graph::command::ItemSource> {
        let source = workspace.capture_item_source_by_id(item).ok()??;
        let owner_surface = match workspace.presentation_for_root(source.root())? {
            crate::graph::workspace::RootPresentationOwner::Main { surface }
            | crate::graph::workspace::RootPresentationOwner::Contained { surface, .. } => surface,
        };
        (owner_surface == surface).then_some(source)
    }

    pub(super) fn surface_items(
        &self,
        surface: crate::ids::SurfaceId,
    ) -> BTreeSet<crate::ids::ItemId> {
        let Some(presentation) = self.workspace.surface(surface) else {
            return BTreeSet::new();
        };
        presentation
            .main_root
            .into_iter()
            .chain(presentation.contained.iter().filter_map(|floating| {
                self.workspace
                    .contained_floating(*floating)
                    .map(|floating| floating.root)
            }))
            .filter_map(|root| self.workspace.root(root).map(|record| record.node))
            .flat_map(|node| self.workspace.collect_items_in_subtree(node))
            .collect()
    }
}
