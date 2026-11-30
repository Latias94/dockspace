//! Adapts the shared docking renderer to the fork's scroll hit identities.

use dockspace::{model::SurfaceId, runtime::DockspaceHostFrame};
use egui_dockspace::{DockInputConfig, DockStyle, PaneView, native_support};
use egui_winit::egui;

use crate::error::{NativeHostProtocolError, NativeRuntimeError};

/// Paint metadata and scroll identities from one egui pass.
#[derive(Debug)]
pub(crate) struct NativeSurfacePaint {
    inner: native_support::NativeSurfacePaint,
    context: egui::Context,
    scroll_identities: Vec<egui::WidgetHitIdentity>,
}

impl std::ops::Deref for NativeSurfacePaint {
    type Target = native_support::NativeSurfacePaint;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl std::ops::DerefMut for NativeSurfacePaint {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl NativeSurfacePaint {
    pub(crate) fn context(&self) -> &egui::Context {
        &self.context
    }

    pub(crate) fn scroll_identities(&self) -> &[egui::WidgetHitIdentity] {
        &self.scroll_identities
    }
}

pub(crate) struct NativePaintInput<'a> {
    pub(crate) config: &'a DockInputConfig,
    pub(crate) drag_visual: native_support::NativeDragVisual,
}

impl<'a> From<&'a DockInputConfig> for NativePaintInput<'a> {
    fn from(config: &'a DockInputConfig) -> Self {
        Self {
            config,
            drag_visual: native_support::NativeDragVisual::Surface,
        }
    }
}

/// Paints one surface with the shared renderer and retains its exact scroll identities.
pub(crate) fn paint_surface<'a>(
    frame: &mut DockspaceHostFrame<'_>,
    instance: egui::Id,
    surface: SurfaceId,
    ui: &mut egui::Ui,
    panes: &mut dyn PaneView,
    style: &DockStyle,
    input: impl Into<NativePaintInput<'a>>,
) -> Result<NativeSurfacePaint, NativeRuntimeError> {
    let input = input.into();
    let mut scroll_identities = Vec::new();
    let mut register_scroll_candidate = |ui: &egui::Ui, rect: egui::Rect, id: egui::Id| {
        let identity = ui.register_scroll_hit_candidate(rect, id);
        scroll_identities.push(identity);
        (identity.id(), identity.layer_id())
    };
    let inner = native_support::paint_surface(
        frame,
        instance,
        surface,
        ui,
        panes,
        style,
        native_support::NativePaintOptions {
            input: input.config,
            drag_visual: input.drag_visual,
            scroll_registrar: &mut register_scroll_candidate,
        },
    )?;
    if inner.scroll_receivers().len() != scroll_identities.len()
        || !inner
            .scroll_receivers()
            .zip(&scroll_identities)
            .all(|(receiver, identity)| {
                receiver.widget_id() == identity.id() && receiver.layer_id() == identity.layer_id()
            })
    {
        return Err(NativeHostProtocolError::ScrollReceiverIdentityMismatch.into());
    }
    Ok(NativeSurfacePaint {
        inner,
        context: ui.ctx().clone(),
        scroll_identities,
    })
}
