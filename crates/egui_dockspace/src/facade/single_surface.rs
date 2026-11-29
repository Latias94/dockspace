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

    fn sole_surface_id(&self) -> Result<SurfaceId, DockspaceErrorSource> {
        self.single_surface_id()
            .ok_or_else(|| DockspaceErrorSource::SingleSurfaceRequiresOne {
                count: self.view().surfaces().count(),
            })
    }
}
