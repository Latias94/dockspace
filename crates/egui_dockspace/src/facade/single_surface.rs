//! Convenience entry points for a workspace with one logical surface.

use egui::{Context, RawInput, Ui};

use super::Dockspace;
use crate::error_detail::DockspaceErrorSource;
use crate::{DockspaceError, DockspaceOutput, DockspaceResponse, PaneView, SurfaceId};

impl Dockspace {
    /// Returns the surface ID when the workspace has exactly one logical surface.
    #[must_use]
    pub fn single_surface_id(&self) -> Option<SurfaceId> {
        let mut surfaces = self.view().surfaces();
        let first = surfaces.next()?;
        surfaces.next().is_none().then(|| first.id())
    }

    /// Measures, paints, and publishes the sole surface inside an egui callback.
    ///
    /// Publication and renderer settlement follow [`Self::show_single_surface`].
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace has other than one surface or the
    /// callback cannot complete the docking frame.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        panes: &mut dyn PaneView,
    ) -> Result<DockspaceResponse, DockspaceError> {
        self.show_single_surface(self.sole_surface_id()?, ui, panes)
    }

    /// Owns a complete egui run for the sole surface and returns its renderer output.
    ///
    /// See [`Self::run_single_surface`] for input recovery and the host's
    /// obligation to settle the returned [`DockspaceOutput`].
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace has other than one surface, output
    /// is backpressured, or the docking frame cannot publish.
    pub fn run(
        &mut self,
        context: &Context,
        input: RawInput,
        panes: &mut dyn PaneView,
    ) -> Result<(DockspaceOutput, DockspaceResponse), DockspaceError> {
        self.run_single_surface(context, input, self.sole_surface_id()?, panes)
    }

    /// Owns a complete egui run with application panels before docking.
    ///
    /// The pane layout uses the space left by `before_docking`. On an empty
    /// workspace this callback can still draw panels and other application UI.
    /// See [`Self::run_with_chrome`] for callback and output settlement semantics.
    ///
    /// # Errors
    ///
    /// Returns an error for multiple logical surfaces, output backpressure, or
    /// a docking frame that cannot publish.
    pub fn run_with_ui(
        &mut self,
        context: &Context,
        input: RawInput,
        panes: &mut dyn PaneView,
        before_docking: impl FnMut(&mut Ui),
    ) -> Result<(DockspaceOutput, DockspaceResponse), DockspaceError> {
        self.run_with_chrome(context, input, panes, before_docking, |_| {})
    }

    /// Owns one egui run with application UI before and after docking.
    ///
    /// Both callbacks receive the root UI on each actual egui pass. Build panels
    /// such as [`egui::Panel::top`] in `before_docking`; docking uses the
    /// remaining space. Use `after_docking` for overlays, modals, and shortcuts
    /// from the input left by pane widgets and the docking adapter. On an empty
    /// workspace, both callbacks run and the response has a deferred surface
    /// contribution. The returned output includes the application UI.
    ///
    /// Record application command intents across passes and apply them after a
    /// successful return. Application side effects are outside the docking
    /// transaction. Keep both callbacks within the current egui run.
    ///
    /// Settle the returned [`DockspaceOutput`] as in [`Self::run_single_surface`].
    ///
    /// # Errors
    ///
    /// Returns an error for multiple logical surfaces or a docking frame that
    /// cannot publish. On output backpressure, both callbacks are deferred.
    /// Recover the original input with [`DockspaceError::into_deferred_input`],
    /// settle the outstanding output, then retry the input in order.
    pub fn run_with_chrome(
        &mut self,
        context: &Context,
        input: RawInput,
        panes: &mut dyn PaneView,
        mut before_docking: impl FnMut(&mut Ui),
        after_docking: impl FnMut(&mut Ui),
    ) -> Result<(DockspaceOutput, DockspaceResponse), DockspaceError> {
        let surface = self.single_or_empty_surface_id()?;
        self.run_owned_surface(
            context,
            input,
            surface,
            panes,
            |ui| {
                before_docking(ui);
                false
            },
            after_docking,
        )
    }

    fn sole_surface_id(&self) -> Result<SurfaceId, DockspaceErrorSource> {
        self.single_or_empty_surface_id()?
            .ok_or(DockspaceErrorSource::SingleSurfaceRequiresOne { count: 0 })
    }

    fn single_or_empty_surface_id(&self) -> Result<Option<SurfaceId>, DockspaceErrorSource> {
        let mut surfaces = self.view().surfaces();
        let first = surfaces.next().map(|surface| surface.id());
        if surfaces.next().is_some() {
            return Err(DockspaceErrorSource::SingleSurfaceRequiresOne {
                count: 2 + surfaces.count(),
            });
        }
        Ok(first)
    }
}
