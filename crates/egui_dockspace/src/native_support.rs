//! Private cross-crate rendering seam for the fork-backed native adapter.
//!
//! The native crate owns the `DockspaceSession`; this module only reuses the
//! ordinary product renderer over an externally owned host frame. Keeping this
//! seam here prevents the native crate from copying a second projection or
//! pane/tab renderer.

use std::collections::BTreeSet;

use dockspace::model::{ItemId, SurfaceId};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceHostFrame, PreparedPaneFocusObservation,
    native::NativeSurfaceReceiverQuery,
    paint::{
        DockPresentationConfig, DockspaceReceiverDescriptor, DockspaceReceiverRole,
        DockspaceSemanticOutput, DockspaceVisualId, SurfaceProgramExecutionReceipt,
        SurfaceUnavailableReason,
    },
    pointer::{PresentedDockReceiver, PresentedDockspaceSurface},
};
use egui::{Id, Ui};

use crate::error::DockspaceError;
use crate::pane::PaneView;
use crate::render;
use crate::style::DockStyle;

#[cfg(feature = "motion")]
pub use crate::facade::motion::motion_frame_for_ui;
pub use crate::focus::{
    retain_skipped_pane_focus, retain_skipped_surface_input_state, sample_host_focus,
};
pub use crate::render::{DeferredEguiSurfaceAction, EguiSurfaceAction};

/// Validates every surface's exact encoded spans after all renderer output hooks.
///
/// Surfaces must be supplied in their synchronous paint order. Private markers
/// are removed once, only after every proof and the complete layer order pass.
/// A rejected output is left unchanged so the caller can inspect or retry it.
pub fn validate_final_outputs<'a>(
    paints: impl IntoIterator<Item = &'a NativeSurfacePaint>,
    output: &mut egui::FullOutput,
) -> bool {
    let mut context = None;
    let mut viewport = None;
    let mut spans = Vec::new();
    for (paint_order, paint) in paints.into_iter().enumerate() {
        if !paint.had_ready_plan {
            continue;
        }
        let Some(proof) = paint.output_proof.as_ref() else {
            return false;
        };
        match context {
            Some(previous) if previous != proof.context() => return false,
            None => context = Some(proof.context()),
            _ => {}
        }
        match viewport {
            Some(previous) if previous != proof.viewport() => return false,
            None => viewport = Some(proof.viewport()),
            _ => {}
        }
        let Some(evidence) = proof.present_spans(output) else {
            return false;
        };
        spans.extend(
            evidence
                .spans
                .into_iter()
                .enumerate()
                .map(|(span_order, span)| (paint_order, span_order, span)),
        );
    }
    if let (Some(context), Some(viewport)) = (context, viewport)
        && !crate::output_proof::spans_follow_paint_order(
            &mut spans,
            &crate::output_proof::final_paint_layer_order(context, viewport),
        )
    {
        return false;
    }
    crate::output_proof::scrub_private_markers(output);
    true
}

/// Validates a native renderer style and diagnoses mismatched mapped settings.
///
/// Reports the first difference using its [`DockStyle`] field name. The
/// mapping preserves the accepted values of core-only settings.
///
/// # Errors
///
/// Returns the original style or presentation configuration failure in the
/// adapter error's source chain.
#[doc(hidden)]
pub fn style_presentation_mismatch(
    style: &DockStyle,
    accepted: &DockPresentationConfig,
) -> Result<Option<&'static str>, DockspaceError> {
    let mapped = style
        .presentation_config_with(accepted)
        .map_err(DockspaceError::from_detail)?;
    Ok(mapped
        .first_difference(accepted)
        .map(|(field, _)| match field {
            "guide_extent" => "drop_guide_extent",
            "guide_gap" => "drop_guide_gap",
            "guide_hit_padding" => "drop_guide_hit_padding",
            "guide_outer_inset" => "drop_guide_outer_inset",
            _ => field,
        }))
}

/// Result of painting one surface against a core-owned host frame.
#[derive(Debug)]
pub struct NativeSurfacePaint {
    surface: SurfaceId,
    viewport_id: egui::ViewportId,
    cumulative_pass_nr: u64,
    had_ready_plan: bool,
    deferred_measurement: bool,
    transient_visuals_complete: bool,
    missing_items: BTreeSet<ItemId>,
    receivers: Vec<NativePaintReceiver>,
    scroll_receivers: Vec<NativeScrollPaintReceiver>,
    semantic_output: Option<DockspaceSemanticOutput>,
    execution_receipt: Option<SurfaceProgramExecutionReceipt>,
    output_proof: Option<crate::output_proof::SurfaceOutputProof>,
    local_actions: Vec<EguiSurfaceAction>,
    menu_action: Option<crate::DockMenuAction>,
    pane_focus_observation: Option<PreparedPaneFocusObservation>,
    pane_focus_needs_repaint: bool,
    #[cfg(feature = "motion")]
    motion_needs_repaint: bool,
    pane_focus_bindings: Vec<(ItemId, Id)>,
}

/// One egui widget identity bound to an exact core receiver in the same pass.
#[derive(Debug, Clone, Copy)]
pub struct NativePaintReceiver {
    viewport_id: egui::ViewportId,
    cumulative_pass_nr: u64,
    widget_id: egui::Id,
    layer_id: egui::LayerId,
    interact_rect: egui::Rect,
    receiver: DockspaceReceiverDescriptor,
}

/// One fork-owned scroll identity bound to an exact core receiver in the same pass.
#[derive(Debug, Clone, Copy)]
pub struct NativeScrollPaintReceiver {
    viewport_id: egui::ViewportId,
    cumulative_pass_nr: u64,
    widget_id: egui::Id,
    layer_id: egui::LayerId,
    receiver: DockspaceReceiverDescriptor,
}

impl NativePaintReceiver {
    /// Returns the viewport whose completed pass owns this binding.
    #[must_use]
    pub const fn viewport_id(self) -> egui::ViewportId {
        self.viewport_id
    }

    /// Returns the exact completed-pass generation owning this binding.
    #[must_use]
    pub const fn cumulative_pass_nr(self) -> u64 {
        self.cumulative_pass_nr
    }

    /// Returns the egui widget identity registered during painting.
    #[must_use]
    pub const fn widget_id(self) -> egui::Id {
        self.widget_id
    }

    /// Returns the exact egui layer containing the widget.
    #[must_use]
    pub const fn layer_id(self) -> egui::LayerId {
        self.layer_id
    }

    /// Returns the stable semantic receiver role.
    #[must_use]
    pub const fn role(self) -> DockspaceReceiverRole {
        self.receiver.role()
    }

    /// Returns the opaque visual identity of this exact receiver.
    #[must_use]
    pub const fn visual_id(self) -> DockspaceVisualId {
        self.receiver.visual_id()
    }

    /// Rebinds this paint-time identity to the exact output named by a core query.
    #[must_use]
    pub fn bind_for_query(
        self,
        query: NativeSurfaceReceiverQuery,
    ) -> Option<PresentedDockReceiver> {
        query.bind_receiver(&self.receiver)
    }

    /// Qualifies this known widget's exact output and interaction bounds for hover clearance.
    ///
    /// The native adapter must first match the unique completed-pass widget and layer.
    #[must_use]
    pub fn clear_hover_lane_for_query(
        self,
        query: NativeSurfaceReceiverQuery,
    ) -> Option<PresentedDockspaceSurface> {
        let point = query.point()?;
        let rect = self.interact_rect;
        if !rect.is_finite()
            || !rect.is_positive()
            || point.x() < f64::from(rect.min.x)
            || point.y() < f64::from(rect.min.y)
            || point.x() >= f64::from(rect.max.x)
            || point.y() >= f64::from(rect.max.y)
        {
            return None;
        }
        query.clear_hover_lane(&self.receiver)
    }
}

impl NativeScrollPaintReceiver {
    /// Returns the viewport whose completed pass owns this binding.
    #[must_use]
    pub const fn viewport_id(self) -> egui::ViewportId {
        self.viewport_id
    }

    /// Returns the exact completed-pass generation owning this binding.
    #[must_use]
    pub const fn cumulative_pass_nr(self) -> u64 {
        self.cumulative_pass_nr
    }

    /// Returns the fork-owned scroll identity.
    #[must_use]
    pub const fn widget_id(self) -> egui::Id {
        self.widget_id
    }

    /// Returns the exact egui layer containing the scroll route.
    #[must_use]
    pub const fn layer_id(self) -> egui::LayerId {
        self.layer_id
    }

    /// Returns the stable semantic receiver role.
    #[must_use]
    pub const fn role(self) -> DockspaceReceiverRole {
        self.receiver.role()
    }

    /// Rebinds this paint-time identity to the exact output named by a core query.
    #[must_use]
    pub fn bind_for_query(
        self,
        query: NativeSurfaceReceiverQuery,
    ) -> Option<PresentedDockReceiver> {
        query.bind_receiver(&self.receiver)
    }
}

impl NativeSurfacePaint {
    /// Returns exact focusable pane targets registered in this output's UI pass.
    pub fn pane_focus_bindings(&self) -> &[(ItemId, Id)] {
        &self.pane_focus_bindings
    }

    /// Validates the exact encoded span after all renderer output hooks.
    /// Private markers are removed only after a successful complete check.
    pub fn validate_final_output(&self, output: &mut egui::FullOutput) -> bool {
        validate_final_outputs(std::iter::once(self), output)
    }
    /// Returns the logical surface painted by this pass.
    #[must_use]
    pub const fn surface(&self) -> SurfaceId {
        self.surface
    }

    /// Returns the viewport whose current pass produced these bindings.
    #[must_use]
    pub const fn viewport_id(&self) -> egui::ViewportId {
        self.viewport_id
    }

    /// Returns the completed-pass generation expected after this pass ends.
    #[must_use]
    pub const fn cumulative_pass_nr(&self) -> u64 {
        self.cumulative_pass_nr
    }

    /// Returns whether a ready core plan was painted.
    #[must_use]
    pub const fn had_ready_plan(&self) -> bool {
        self.had_ready_plan
    }

    /// Returns whether the frame should retain the current contribution rather
    /// than publish a new measured contribution.
    #[must_use]
    pub const fn deferred_measurement(&self) -> bool {
        self.deferred_measurement
    }

    /// Returns whether every transient visual required by the ready plan was
    /// actually painted in this pass.
    #[must_use]
    pub const fn transient_visuals_complete(&self) -> bool {
        self.transient_visuals_complete
    }

    /// Returns pane identities which were missing from the application catalog.
    #[must_use]
    pub fn missing_items(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.missing_items.iter().copied()
    }

    /// Returns every egui widget bound to one exact core receiver in paint order.
    pub fn receivers(&self) -> impl ExactSizeIterator<Item = NativePaintReceiver> + '_ {
        self.receivers.iter().copied()
    }

    /// Returns every fork-owned scroll identity bound in paint order.
    pub fn scroll_receivers(
        &self,
    ) -> impl ExactSizeIterator<Item = NativeScrollPaintReceiver> + '_ {
        self.scroll_receivers.iter().copied()
    }

    /// Returns the exact semantic output represented by this ready paint pass.
    #[must_use]
    pub const fn semantic_output(&self) -> Option<DockspaceSemanticOutput> {
        self.semantic_output
    }

    /// Confirms this exact completed paint against the host frame which issued
    /// its surface plan.
    ///
    /// Returns `false` when no complete ready program was painted or its affine
    /// completion capability was already consumed. The receipt itself never
    /// crosses the adapter seam.
    pub fn confirm_into(
        &mut self,
        frame: &mut DockspaceHostFrame<'_>,
    ) -> Result<bool, DockspaceError> {
        let Some(receipt) = self.execution_receipt.take() else {
            return Ok(false);
        };
        frame
            .confirm_surface_painted(receipt)
            .map_err(DockspaceError::from_detail)?;
        Ok(true)
    }

    /// Takes user actions which survive an egui discarded pass.
    pub fn take_local_actions(&mut self) -> Vec<EguiSurfaceAction> {
        std::mem::take(&mut self.local_actions)
    }

    /// Takes the application menu activation to deliver after the original run commits.
    ///
    /// Retain it across discarded passes and deliver it only once. Schedule
    /// the owning application update so it can process any queued commands.
    pub fn take_menu_action(&mut self) -> Option<crate::DockMenuAction> {
        self.menu_action.take()
    }

    /// Takes the pane-focus observation owned only by this exact pass.
    pub fn take_pane_focus_observation(&mut self) -> Option<PreparedPaneFocusObservation> {
        self.pane_focus_observation.take()
    }

    /// Returns whether a new focus request or changed observation needs a follow-up frame.
    ///
    /// Repeated unchanged observations retain their exact presentation ownership
    /// without independently scheduling another paint.
    #[must_use]
    pub const fn pane_focus_needs_repaint(&self) -> bool {
        self.pane_focus_needs_repaint
    }

    /// Whether a decoration track needs another sample after this exact output
    /// settles. Native hosts must use their presentation-terminal wakeup rather
    /// than poll while output capacity is unavailable.
    #[cfg(feature = "motion")]
    #[must_use]
    pub const fn motion_needs_repaint(&self) -> bool {
        self.motion_needs_repaint
    }
}

/// Draws the current payload into a passive native drag preview.
///
/// A subtree retains its selected tabs, splits and grid tracks. An item pulled
/// from a tab group gets its own tab strip. No surface receipts are produced.
pub fn paint_dragged_content(
    ui: &mut Ui,
    style: &DockStyle,
    panes: &dyn PaneView,
    item: Option<ItemId>,
    subtree: Option<dockspace::model::DockspaceNodeView<'_>>,
) {
    paint_dragged_content_with_chrome(
        ui,
        style,
        panes,
        item,
        subtree,
        &DockPolicy::default(),
        true,
    );
}

/// Draws a passive native drag preview with the workspace's tab policy.
///
/// Pass the current window's decoration state. An undecorated preview paints
/// its own frame inside the client bounds.
#[doc(hidden)]
pub fn paint_dragged_content_with_chrome(
    ui: &mut Ui,
    style: &DockStyle,
    panes: &dyn PaneView,
    item: Option<ItemId>,
    subtree: Option<dockspace::model::DockspaceNodeView<'_>>,
    policy: &DockPolicy,
    decorated: bool,
) {
    render::provisional::paint(ui, style, panes, item, subtree, policy, decorated);
}

/// Registers the framework hit identity for a scroll receiver.
pub type NativeScrollRegistrar<'a> = dyn FnMut(&Ui, egui::Rect, Id) -> (Id, egui::LayerId) + 'a;

/// Where the host is displaying this surface's committed native drag.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum NativeDragVisual {
    /// Use the ordinary in-surface drag feedback.
    #[default]
    Surface,
    /// A separate passive OS window is showing the drag.
    Provisional,
    /// This already-managed child is moving with the drag and showing its content.
    ExistingWindow,
}

/// Native input and visual information for a surface paint pass.
pub struct NativePaintOptions<'a> {
    /// Docking input preferences for this surface.
    pub input: &'a crate::DockInputConfig,
    /// The native window displaying this surface's tear-off preview, if any.
    pub drag_visual: NativeDragVisual,
    /// Registers the scroll hit identity used by the native host.
    pub scroll_registrar: &'a mut NativeScrollRegistrar<'a>,
}

/// Paints one ready surface using the same renderer as the ordinary product
/// facade. Semantic actions retain their event origins across egui discarded
/// passes. Paint completion, receiver declarations, and pane-focus observations
/// remain owned by the exact final pass.
pub fn paint_surface(
    frame: &mut DockspaceHostFrame<'_>,
    instance_id: Id,
    surface: SurfaceId,
    ui: &mut Ui,
    panes: &mut dyn PaneView,
    style: &DockStyle,
    options: NativePaintOptions<'_>,
) -> Result<NativeSurfacePaint, DockspaceError> {
    let viewport_id = ui.ctx().viewport_id();
    let cumulative_pass_nr = ui
        .ctx()
        .cumulative_pass_nr_for(viewport_id)
        .saturating_add(1);
    let dock_rect = ui.available_rect_before_wrap();
    let Some(plan) = frame
        .paint_plan(surface)
        .map_err(DockspaceError::from_detail)?
    else {
        render::release_host_keys(ui, instance_id, surface, Vec::new());
        ui.allocate_rect(dock_rect, egui::Sense::hover());
        let visuals = style.resolved_visuals(ui.visuals());
        ui.painter()
            .rect_filled(dock_rect, 0.0, visuals.workspace_fill);
        return Ok(NativeSurfacePaint {
            surface,
            viewport_id,
            cumulative_pass_nr,
            had_ready_plan: false,
            deferred_measurement: false,
            transient_visuals_complete: true,
            missing_items: BTreeSet::new(),
            receivers: Vec::new(),
            scroll_receivers: Vec::new(),
            semantic_output: None,
            execution_receipt: None,
            output_proof: None,
            local_actions: Vec::new(),
            menu_action: None,
            pane_focus_observation: None,
            pane_focus_needs_repaint: false,
            #[cfg(feature = "motion")]
            motion_needs_repaint: false,
            pane_focus_bindings: Vec::new(),
        });
    };

    let semantic_output = plan.semantic_output();
    render::prepare_menu_layer(ui, instance_id, surface);
    let capture = crate::output_proof::SurfaceOutputCapture::begin_multilayer(ui.painter());
    let painted = render::paint_surface(
        ui,
        instance_id,
        plan,
        panes,
        style,
        render::PaintResources::default(),
        render::SurfaceInput {
            config: options.input,
            authority: render::PointerActionAuthority::ExternalJournal,
            drag_visual: options.drag_visual,
            scroll_registrar: Some(options.scroll_registrar),
        },
    )
    .map_err(DockspaceError::from_detail)?;
    Ok(NativeSurfacePaint {
        surface,
        viewport_id,
        cumulative_pass_nr,
        had_ready_plan: true,
        deferred_measurement: painted.defer_measurement,
        transient_visuals_complete: painted.transient_visuals_complete,
        missing_items: painted.missing_items,
        receivers: painted
            .receivers
            .into_iter()
            .map(|binding| NativePaintReceiver {
                viewport_id,
                cumulative_pass_nr,
                widget_id: binding.widget_id,
                layer_id: binding.layer_id,
                interact_rect: binding.interact_rect,
                receiver: binding.receiver,
            })
            .collect(),
        scroll_receivers: painted
            .scroll_receivers
            .into_iter()
            .map(|binding| NativeScrollPaintReceiver {
                viewport_id,
                cumulative_pass_nr,
                widget_id: binding.widget_id,
                layer_id: binding.layer_id,
                receiver: binding.receiver,
            })
            .collect(),
        semantic_output: Some(semantic_output),
        execution_receipt: painted.execution_receipt,
        output_proof: capture.finish(ui.painter()),
        local_actions: painted.local_actions,
        menu_action: painted.menu_action,
        pane_focus_observation: painted.pane_focus_observation,
        pane_focus_needs_repaint: painted.pane_focus_needs_repaint,
        #[cfg(feature = "motion")]
        motion_needs_repaint: painted.motion_needs_repaint,
        pane_focus_bindings: painted.pane_focus_bindings,
    })
}

/// Stages one committed context-menu event for this exact native paint pass.
///
/// The host must verify the request's workspace version, logical surface and
/// current native binding before staging it. This grants no action authority;
/// the matching visible tab or root still prepares every command from its plan.
#[doc(hidden)]
pub fn stage_touch_context_menu(
    ui: &Ui,
    instance: egui::Id,
    request: dockspace::runtime::pointer::DockspaceContextMenuRequest,
) {
    crate::touch_menu::stage_touch_context_menu(ui, instance, request);
}

/// Supplies the egui measurements required to compile the next core surface
/// contribution. This is intentionally separate from painting: a native host
/// can paint a previously accepted plan and acknowledge its output while a
/// later frame measures the next plan. The tab-list popup uses the intersection
/// of `popup_rect` and the supplied UI's paint clip.
pub fn measure_surface(
    frame: &mut DockspaceHostFrame<'_>,
    surface: SurfaceId,
    ui: &Ui,
    dock_rect: egui::Rect,
    popup_rect: egui::Rect,
    panes: &dyn PaneView,
    style: &DockStyle,
) -> Result<BTreeSet<ItemId>, DockspaceError> {
    render::measure_surface(
        frame, surface, ui, dock_rect, popup_rect, panes, style, None,
    )
}

/// Explicitly settles every surface not painted by the native host callback.
pub fn defer_unpainted_surfaces(frame: &mut DockspaceHostFrame<'_>) -> Result<(), DockspaceError> {
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .map_err(DockspaceError::from_detail)
}

#[cfg(test)]
mod output_tests;

#[cfg(test)]
mod style_tests {
    use std::error::Error as _;
    use std::time::Duration;

    use super::{DockPresentationConfig, DockStyle, style_presentation_mismatch};
    use crate::error::{DockspaceErrorKind, DockspaceErrorSource};
    use crate::style::DockStyleError;

    #[test]
    fn complete_style_comparison_preserves_core_only_settings_and_visual_overrides() {
        let accepted = DockStyle::default()
            .presentation_config()
            .unwrap()
            .to_builder()
            .pointer_drag_start_distance(12.25)
            .magnetic_center_fraction(0.6)
            .target_release_hysteresis(10.0)
            .native_tear_off_edge_hysteresis(0.0)
            .build()
            .unwrap();
        let mut style = DockStyle {
            ghost_offset: egui::vec2(32.0, 48.0),
            ..DockStyle::default()
        };
        style.visuals.tab_fill = Some(egui::Color32::RED);
        assert_eq!(
            style_presentation_mismatch(&style, &accepted).unwrap(),
            None
        );
        assert_eq!(style.presentation_config_with(&accepted).unwrap(), accepted);
    }

    #[test]
    fn mapped_geometry_and_timing_mismatches_still_report_their_field() {
        let accepted = DockStyle::default().presentation_config().unwrap();
        for (field, style) in [
            (
                "tab_bar_height",
                DockStyle {
                    tab_bar_height: 44.0,
                    ..DockStyle::default()
                },
            ),
            (
                "touch_long_press_delay",
                DockStyle {
                    touch_long_press_delay: Duration::from_millis(500),
                    tab_bar_height: 44.0,
                    ..DockStyle::default()
                },
            ),
            (
                "tab_close_extent",
                DockStyle {
                    tab_close_extent: 20.0,
                    ..DockStyle::default()
                },
            ),
            (
                "drop_guide_gap",
                DockStyle {
                    drop_guide_gap: 16.0,
                    ..DockStyle::default()
                },
            ),
        ] {
            assert_eq!(
                style_presentation_mismatch(&style, &accepted).unwrap(),
                Some(field)
            );
        }
    }

    #[test]
    fn adapter_only_style_validation_precedes_equal_mapped_configuration() {
        let accepted = DockPresentationConfig::default();
        let style = DockStyle {
            ghost_offset: egui::vec2(f32::NAN, 0.0),
            ..DockStyle::default()
        };
        assert!(style.presentation_config_with(&accepted).is_err());
        let error = style_presentation_mismatch(&style, &accepted).unwrap_err();
        assert_eq!(error.kind(), DockspaceErrorKind::InvalidConfiguration);
        assert!(matches!(
            error
                .source()
                .unwrap()
                .downcast_ref::<DockspaceErrorSource>(),
            Some(DockspaceErrorSource::Style(DockStyleError::NonFinite {
                field: "ghost_offset.x"
            }))
        ));
    }
}
