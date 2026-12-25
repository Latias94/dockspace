//! Managed pop-outs, provisional tear-off viewports, and window geometry synchronization.

use super::EguiDockWorkspace;
use super::focus::allows_workspace_interaction;
use super::gestures::{Gesture, pointer_press};
use super::paint::{ACTION_BUTTON_WIDTH, ActionIcon, action_button, top_corners};
use super::paint::{label_anchor, logical_bounds, paint_slot, to_egui_rect};
use super::surface::SurfaceMount;
use crate::multiview::{
    EguiScale, InitialPopOutPlacement, fallback_monitor_bounds, placement_to_egui_rect,
    pop_out_viewport_builder, provisional_viewport_builder, viewport_placement_from_egui,
};
#[cfg(feature = "native-multiview")]
use crate::multiview::{
    NativePlacementUpdate, NativeViewportHandles, apply_native_viewport_placement,
    apply_provisional_window_update, native_viewport_placement, provisional_needs_x11_reapply,
};
use crate::pane::PaneViewer;
use dockspace::{
    CloseScope, DockEffect, DockEvent, DragSource, ItemId, PhysicalRect, SurfaceId, SurfaceKind,
    ViewportPlacement,
};
use dockspace_chrome::{ContentSlotSpec, HeaderActionId, HeaderActionSlot, SolvedHeader};
#[cfg(feature = "native-multiview")]
use dockspace_host::placement::ObservedPlacement;
use dockspace_host::{
    menus::pop_out_leaves_open_item,
    session::{
        DeliveredWindow, ExistingWindowSlot, ReconcilePlan, SurfaceInstance, WindowSlotState,
    },
    windows::{PlacementSync, ProvisionalCoordinator, ProvisionalTransition, prune_node_map},
};
#[cfg(feature = "native-multiview")]
use dockspace_os::ProvisionalWindowState;
use egui::{
    Context, CursorIcon, FontId, Id, LayerId, Layout, Order, PointerButton, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, ViewportCommand, ViewportId,
};
#[cfg(feature = "native-multiview")]
use std::time::Duration;

#[derive(Clone, Debug)]
pub(super) struct ProvisionalViewportState {
    pub(super) coordinator: ProvisionalCoordinator,
    pub(super) title: String,
    #[cfg(feature = "native-multiview")]
    pub(super) native_state: ProvisionalWindowState,
}

impl ProvisionalViewportState {
    pub(super) const fn new(surface: SurfaceId, bounds: PhysicalRect, title: String) -> Self {
        Self {
            coordinator: ProvisionalCoordinator::new(surface, bounds),
            title,
            #[cfg(feature = "native-multiview")]
            native_state: ProvisionalWindowState {
                placement: None,
                visible: None,
                passthrough: None,
                native_configured: false,
                connection_generation: 0,
            },
        }
    }

    pub(super) const fn surface(&self) -> SurfaceId {
        self.coordinator.surface()
    }

    pub(super) const fn bounds(&self) -> PhysicalRect {
        self.coordinator.desired().bounds
    }

    pub(super) const fn desired_visible(&self) -> bool {
        self.coordinator.desired().visible
    }

    pub(super) fn is_effectively_visible(&self) -> bool {
        self.coordinator.is_effectively_visible()
    }
}

#[derive(Default)]
pub(super) struct PopOutPlacement {
    sync: PlacementSync,
    restore_requested: bool,
}

// Windows actually mounted or handed to the host. Queued opens can still be
// superseded by another reset before the host consumes them.
pub(super) struct HostedPopOut {
    instance: SurfaceInstance,
    viewport: ViewportId,
    mount: Option<SurfaceMount>,
    placement: Option<ViewportPlacement>,
    title: Option<String>,
    title_item: Option<ItemId>,
}

pub(super) struct ReconcileOutcome {
    rebound_mounts: Vec<(SurfaceId, SurfaceMount)>,
    rebound_titles: Vec<(SurfaceId, String)>,
    effects: Vec<DockEffect>,
}

pub(super) fn existing_window_slots<'a>(
    hosted_provisional: Option<(SurfaceInstance, ViewportId)>,
    hosted_pop_outs: &'a std::collections::BTreeMap<SurfaceId, HostedPopOut>,
    placement_sync: &std::collections::BTreeMap<SurfaceId, PopOutPlacement>,
    custom_host: bool,
) -> Vec<ExistingWindowSlot<DeliveredWindow<'a, Option<SurfaceMount>>>> {
    let ghost = hosted_provisional.map(|(instance, _)| ExistingWindowSlot {
        instance,
        state: WindowSlotState::Ready,
        kind: SurfaceKind::Provisional,
        handle: DeliveredWindow {
            mount: None,
            title: None,
            title_item: None,
            placement: None,
        },
    });
    let windows = hosted_pop_outs
        .iter()
        .map(|(&id, window)| ExistingWindowSlot {
            instance: window.instance,
            state: WindowSlotState::Ready,
            kind: SurfaceKind::PopOut,
            handle: DeliveredWindow {
                mount: window.mount,
                title: window.title.as_deref(),
                title_item: window.title_item,
                placement: window.placement.filter(|_| {
                    custom_host
                        || placement_sync
                            .get(&id)
                            .is_none_or(|p| p.sync.pending().is_none())
                }),
            },
        });
    ghost.into_iter().chain(windows).collect()
}

pub(super) fn extract_reconcile_outcome(
    dockspace: &mut dockspace::Dockspace,
    plan: &ReconcilePlan<DeliveredWindow<'_, Option<SurfaceMount>>>,
) -> ReconcileOutcome {
    let mut effects = Vec::new();
    plan.rebuild_effects(dockspace, &mut effects);
    let rebound_mounts = plan
        .rebind
        .iter()
        .filter_map(|slot| slot.handle.mount.map(|mount| (slot.instance.0, mount)))
        .collect();
    let rebound_titles = plan
        .rebind
        .iter()
        .filter_map(|slot| {
            slot.handle
                .title
                .map(|title| (slot.instance.0, title.to_owned()))
        })
        .collect();
    ReconcileOutcome {
        rebound_mounts,
        rebound_titles,
        effects,
    }
}

impl PopOutPlacement {
    fn new(placement: ViewportPlacement) -> Self {
        let mut sync = PlacementSync::default();
        sync.request(placement, false);
        Self {
            sync,
            restore_requested: false,
        }
    }
}

impl EguiDockWorkspace {
    pub(super) fn pop_out_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.dockspace.surfaces_iter().filter(|&sid| {
            // Immediate viewports need a final pass to deliver their Close commands.
            self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut)
                && (!self.closes.retiring_children() || self.hosted_pop_outs.contains_key(&sid))
        })
    }

    pub(super) fn show_pop_out(
        &mut self,
        sid: SurfaceId,
        index: usize,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        self.flush_stale_elevated_layers(ui.ctx());
        // An earlier viewport can retire a window in the current pass.
        if self.dockspace.surface_kind(sid) != Some(SurfaceKind::PopOut) {
            return;
        }
        let ctx = ui.ctx();
        let vid = self.viewport_id(sid);
        let title = self
            .pop_out_titles
            .get(&sid)
            .cloned()
            .or_else(|| {
                self.title_item(sid)
                    .map(|item| viewer.title(item).text().to_owned())
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| {
                self.resolve_style(sid, ui.visuals())
                    .labels
                    .window_title
                    .replace("{id}", &sid.get().to_string())
            });
        let initial_placement = self.initial_pop_out_placements.remove(&sid);
        let content = ctx.content_rect();
        let offset = 56.0 + (index % 8) as f32 * 28.0;
        let position = content.min + Vec2::splat(offset);
        let embed = ctx.embed_viewports();
        let host_scale = EguiScale::current(ctx);
        let host_reports_frames = ctx.input(|input| {
            input.viewport().outer_rect.is_some() || input.viewport().inner_rect.is_some()
        });
        let fallback_bounds = if embed {
            Some(content)
        } else {
            ctx.input(|input| fallback_monitor_bounds(input.viewport()))
        };
        let mut builder =
            pop_out_viewport_builder(&title, initial_placement, host_scale, fallback_bounds);
        if let Some(InitialPopOutPlacement::Saved(placement)) = initial_placement {
            self.placement_sync
                .insert(sid, PopOutPlacement::new(placement));
        }
        if !embed
            && initial_placement.is_some()
            && egui::AreaState::load(ctx, Id::unique(vid)).is_none()
        {
            ctx.memory_mut(|memory| {
                memory.areas_mut().set_state(
                    LayerId::new(Order::Middle, Id::unique(vid)),
                    egui::AreaState {
                        pivot_pos: Some(position),
                        interactable: false,
                        ..Default::default()
                    },
                );
            });
        }
        if embed {
            let limit = (content.size() - Vec2::splat(82.0)).max(Vec2::splat(1.0));
            builder
                .inner_size
                .get_or_insert(Vec2::new(560.0, 420.0).min(limit));
            let position = builder.position.unwrap_or(position);
            let mut window = egui::Window::from_viewport(vid, builder)
                .title_bar(false)
                .drag_area(egui::WindowDrag::Off)
                .collapsible(false)
                .enabled(ui.is_enabled())
                .default_pos(position);
            if let Some(pending) = self
                .placement_sync
                .remove(&sid)
                .and_then(|p| p.sync.pending())
            {
                let (pos, size, maximized) =
                    placement_to_egui_rect(pending.placement, host_scale, fallback_bounds);
                let (pos, size) = if maximized {
                    (content.min, content.size())
                } else {
                    (pos, size.min(content.size()))
                };
                window = window.current_pos(pos).min_size(size).max_size(size);
            }
            if let Some(response) = window.show(ctx, |pop_ui| {
                let drag_delta = self.render_embedded_header(sid, &title, pop_ui, viewer);
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        None,
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                } else {
                    self.clear_elevated_layers(sid, pop_ui.ctx());
                }
                drag_delta
            }) && let Some(delta) = response.inner.filter(|delta| *delta != Vec2::ZERO)
            {
                let layer = embedded_window_layer(vid);
                if let Some(mut area) = egui::AreaState::load(ctx, layer.id) {
                    let bounds = area.rect();
                    let upper = (content.max - bounds.size()).max(content.min);
                    area.set_left_top_pos((bounds.min + delta).clamp(content.min, upper));
                    ctx.memory_mut(|memory| memory.areas_mut().set_state(layer, area));
                    ctx.move_to_top(layer);
                    ctx.request_repaint();
                }
            }
        } else {
            ctx.show_viewport_immediate(vid, builder, |pop_ui, class| {
                self.flush_stale_elevated_layers(pop_ui.ctx());
                // A missing immediate renderer falls back to the parent window even
                // when embedding was not requested. Its frame and close belong to the parent.
                let native = class != egui::ViewportClass::EmbeddedWindow;
                if native {
                    self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                    let monitor = fallback_bounds.map(|rect| {
                        rect / (EguiScale::current(pop_ui.ctx()).units() / host_scale.units())
                            as f32
                    });
                    if !self.apply_pending_pop_out_placement(
                        sid,
                        vid,
                        pop_ui.ctx(),
                        monitor,
                        host_reports_frames,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    ) {
                        self.record_pop_out_placement(
                            sid,
                            vid,
                            pop_ui.ctx(),
                            #[cfg(feature = "native-multiview")]
                            handles,
                        );
                    }
                }
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        native.then_some(vid),
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                } else {
                    self.clear_elevated_layers(sid, pop_ui.ctx());
                }
            });
        }
    }

    #[cfg(feature = "native-multiview")]
    pub(super) fn set_native_tear_off_available(
        &mut self,
        handles: Option<&impl NativeViewportHandles>,
        ctx: &Context,
    ) {
        let available =
            handles.is_some_and(|handles| handles.can_sample_desktop(ctx.viewport_id()));
        if self.native_tear_off_available != available {
            self.native_tear_off_available = available;
            ctx.request_repaint();
        }
    }

    pub(super) fn show_provisional_viewport(
        &mut self,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        if let Some(prov) = self.provisional.clone() {
            let prov_vid = self.viewport_id(prov.surface());
            if ctx.embed_viewports() {
                if prov.desired_visible() {
                    ctx.show_viewport_immediate(
                        prov_vid,
                        provisional_viewport_builder(
                            prov.bounds(),
                            &prov.title,
                            true,
                            EguiScale::current(ctx).units(),
                            false,
                        ),
                        |ghost_ui, _| self.render_provisional(&prov, ghost_ui, viewer),
                    );
                }
            } else {
                #[cfg(feature = "native-multiview")]
                let native_managed = handles.is_some() && prov.native_state.native_configured;
                #[cfg(not(feature = "native-multiview"))]
                let native_managed = false;
                let builder = provisional_viewport_builder(
                    prov.bounds(),
                    &prov.title,
                    prov.desired_visible(),
                    EguiScale::current(ctx).units(),
                    native_managed,
                );
                ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, class| {
                    #[cfg(feature = "native-multiview")]
                    if class != egui::ViewportClass::EmbeddedWindow
                        && let Some(handles) = handles
                        && let Some(state) = &mut self.provisional
                    {
                        state.coordinator.set_native_managed(true);
                        let x11_reconnected = provisional_needs_x11_reapply(
                            &state.native_state,
                            dockspace_os::x11_connection_generation(),
                        );
                        let target = state
                            .coordinator
                            .pending_target()
                            .or_else(|| x11_reconnected.then(|| state.coordinator.desired()));
                        if let Some(target) = target {
                            let ok = apply_provisional_window_update(
                                handles,
                                prov_vid,
                                target,
                                &mut state.native_state,
                            );
                            if state.coordinator.record_apply_result(target, ok, false)
                                == ProvisionalTransition::Retry
                            {
                                ctx.request_repaint_after(Duration::from_millis(16));
                            }
                        }
                    }
                    let _ = class;
                    if let Some(current) = self.provisional.clone() {
                        self.render_provisional(&current, ghost_ui, viewer);
                    }
                });
            }
        }
    }

    pub(super) fn render_provisional(
        &mut self,
        prov: &ProvisionalViewportState,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) {
        let preview_item = self.preview.live_item();
        if !prov.is_effectively_visible()
            || self.preview.omit_source() != preview_item
            || preview_item.is_some_and(|item| !self.mark_item_rendered(ui.ctx(), item))
        {
            return;
        }
        let style = self.resolve_style(prov.surface(), ui.visuals());
        let rect = ui.available_rect_before_wrap();
        if rect.width() <= 4.0 || rect.height() <= 4.0 {
            return;
        }
        let fill = if preview_item.is_some() {
            style.theme.surfaces.pane
        } else {
            style.theme.overlays.floating_preview_fill
        };
        ui.painter().rect(
            rect.shrink(1.0),
            style.metrics.floating_radius,
            fill,
            Stroke::new(2.0, style.theme.overlays.floating_preview_border),
            StrokeKind::Inside,
        );
        let inner = rect.shrink(2.0);
        let mut content = ui.new_child(
            UiBuilder::new()
                .ui_stack_info(
                    crate::pane::hint(&style.labels.provisional_footer, &style)
                        .with_tag_value(crate::pane::PREVIEW_DIRECTION, self.direction),
                )
                .id_salt(self.widget_id(("provisional", prov.surface())))
                .max_rect(inner)
                .layout(Layout::top_down(egui::Align::Min)),
        );
        content.set_clip_rect(inner.intersect(ui.clip_rect()));
        viewer.provisional_preview_ui(&mut content, &prov.title, preview_item);
    }

    fn render_embedded_header(
        &mut self,
        surface: SurfaceId,
        title: &str,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) -> Vec2 {
        let scope = CloseScope::Surface(surface);
        let style = self.resolve_style(surface, ui.visuals());
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), style.metrics.floating_title_height),
            Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            top_corners(style.metrics.floating_radius),
            style.theme.floating.title_bg_frontmost,
        );
        painter.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(
                style.metrics.border_width,
                style.theme.floating.title_border,
            ),
        );
        let bounds = logical_bounds(rect);
        let width = f64::from(ACTION_BUTTON_WIDTH);
        // Keep both positions stable when there is room. Enabled actions win the
        // last slot, with Dock Back preferred when both are available.
        let can_dock_back = self.dockspace.can_dock_back(surface).is_ok();
        let can_close = self.can_close_scope(scope, viewer);
        let actions = [
            HeaderActionSlot::new(
                HeaderActionId::DockBack,
                width,
                if can_dock_back { 2 } else { 0 },
            ),
            HeaderActionSlot::new(HeaderActionId::Close, width, u8::from(can_close)),
        ];
        let header = SolvedHeader::solve(bounds, self.direction, 0.0, 8.0, &[], &actions);
        let label_rect = to_egui_rect(header.content_bounds, rect);
        let slots =
            header.content_slots(bounds, ContentSlotSpec::default().with_padding(10.0, 0.0));
        if let Some((p, r)) = paint_slot(&painter, slots.text, rect) {
            let (pos, align) = label_anchor(r, self.direction);
            p.text(
                pos,
                align,
                title,
                FontId::proportional(13.0),
                style.theme.floating.title_ink_frontmost,
            );
        }
        let id = self.widget_id(("embedded_header", surface));
        let drag = ui
            .interact(label_rect, id.with("drag"), Sense::DRAG)
            .on_hover_cursor(CursorIcon::Grab);
        let interactive = allows_workspace_interaction(ui) && !self.gesture.blocks_widgets();
        if interactive
            && pointer_press(ui.ctx(), PointerButton::Primary).is_some_and(|pos| {
                label_rect.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
            })
        {
            self.claim_keyboard(surface, ui.ctx());
        }
        if let Some(button) = header.action_bounds(HeaderActionId::DockBack)
            && action_button(
                ui,
                to_egui_rect(button, rect),
                id,
                ActionIcon::DockBack,
                &style.labels.dock_back,
                interactive && can_dock_back,
                &style,
            )
        {
            let _ = self.dock_surface_back(surface);
        } else if let Some(button) = header.action_bounds(HeaderActionId::Close)
            && action_button(
                ui,
                to_egui_rect(button, rect),
                id,
                ActionIcon::Close,
                &style.labels.close_window,
                interactive && can_close,
                &style,
            )
        {
            let _ = self.request_interactive_close(scope, viewer);
        }
        if interactive && drag.dragged_by(PointerButton::Primary) {
            drag.drag_delta()
        } else {
            Vec2::ZERO
        }
    }

    fn title_item(&self, surface: SurfaceId) -> Option<ItemId> {
        self.dockspace.first_active_item(surface)
    }

    pub(super) fn surface_instance(&self, id: SurfaceId) -> SurfaceInstance {
        self.hosted_pop_outs.get(&id).map_or(
            SurfaceInstance(id, self.session.session().generation()),
            |h| h.instance,
        )
    }

    pub(super) fn surviving_pop_out(&self, surface: SurfaceId) -> bool {
        self.hosted_pop_outs.contains_key(&surface)
            && self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut)
    }

    fn new_window_instance(&mut self, surface: SurfaceId) -> SurfaceInstance {
        self.next_window = self
            .next_window
            .checked_add(1)
            .expect("window generation exhausted");
        SurfaceInstance(surface, self.next_window)
    }

    pub(super) fn pop_out_viewports(&self) -> Vec<ViewportId> {
        // A queued close still refers to a live custom window. A queued open has no handle yet.
        let preview = if self.host_effects.is_some() {
            self.hosted_provisional.map(|(_, viewport)| viewport)
        } else {
            self.provisional
                .as_ref()
                .map(|p| self.viewport_id(p.surface()))
        };
        self.hosted_pop_outs
            .values()
            .map(|window| window.viewport)
            .chain(preview)
            .collect()
    }

    pub(super) fn record_hosted_window(&mut self, surface: SurfaceId) {
        match self.dockspace.surface_kind(surface) {
            Some(SurfaceKind::Provisional) => {
                let viewport = self.viewport_id(surface);
                if let Some((_, previous)) = &mut self.hosted_provisional {
                    *previous = viewport;
                } else {
                    self.hosted_provisional = Some((self.new_window_instance(surface), viewport));
                }
            }
            Some(SurfaceKind::PopOut) => {
                let viewport = self.viewport_id(surface);
                let placement = self.dockspace.surface_viewport_placement(surface);
                let mount = self.surface_mounts.get(&surface).copied();
                if let Some(hosted) = self.hosted_pop_outs.get_mut(&surface) {
                    hosted.viewport = viewport;
                    hosted.mount = mount;
                    if self.host_effects.is_none() {
                        hosted.placement = placement;
                    }
                    return;
                }
                let title = self.pop_out_titles.get(&surface).cloned();
                let title_item = if title.is_none() {
                    self.title_item(surface)
                } else {
                    None
                };
                let instance = self.new_window_instance(surface);
                self.hosted_pop_outs.insert(
                    surface,
                    HostedPopOut {
                        instance,
                        viewport,
                        mount,
                        placement,
                        title,
                        title_item,
                    },
                );
            }
            _ => {}
        }
    }

    pub(super) fn record_host_effects(&mut self, effects: &[DockEffect]) {
        for effect in effects {
            match *effect {
                DockEffect::CloseSurface { surface } => {
                    self.hosted_pop_outs.remove(&surface);
                    self.hosted_provisional
                        .take_if(|(slot, _)| slot.0 == surface);
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    if let Some(window) = self.hosted_pop_outs.get_mut(&surface) {
                        window.placement = Some(placement);
                    }
                }
                DockEffect::UpdateSurfaceTitle { surface, ref title } => {
                    self.record_window_title(surface, title.as_deref());
                }
                DockEffect::OpenSurface { surface, .. }
                | DockEffect::CreateProvisionalSurface { surface, .. } => {
                    self.record_hosted_window(surface);
                }
                _ => {}
            }
        }
    }

    pub(super) fn finish_viewport_reconcile(&mut self, mut outcome: ReconcileOutcome) {
        self.placement_sync
            .retain(|&id, _| self.dockspace.surface_kind(id) == Some(SurfaceKind::PopOut));
        for state in self.placement_sync.values_mut() {
            state.sync.clear_for_unplaced_surface(None);
            state.restore_requested = false;
        }
        self.provisional = None;
        self.initial_pop_out_placements.clear();
        let primary_mount = self.surface_mounts.remove(&self.bound_primary);
        self.bound_primary = self.dockspace.primary_surface();
        self.surface_mounts.clear();
        self.pop_out_titles.clear();
        for (id, mount) in outcome.rebound_mounts {
            self.surface_mounts.insert(id, mount);
        }
        for (id, title) in outcome.rebound_titles {
            self.pop_out_titles.insert(id, title);
        }
        if let Some(mount) = primary_mount {
            self.surface_mounts.insert(self.bound_primary, mount);
        }
        if let Some(queue) = &mut self.host_effects {
            queue.clear();
        } else {
            self.hosted_provisional = None;
        }
        for (&id, hosted) in &mut self.hosted_pop_outs {
            if self.dockspace.surface_viewport_placement(id).is_none() {
                hosted.placement = None;
            }
        }
        // Retirements describe old instances. They must never clear a new primary mount.
        outcome.effects.retain(|effect| {
            if let DockEffect::CloseSurface { surface } = *effect {
                if let Some(queue) = &mut self.host_effects {
                    queue.push(effect.clone());
                } else {
                    self.hosted_pop_outs.remove(&surface);
                }
                false
            } else {
                true
            }
        });
        self.apply_core_effects(outcome.effects);
    }

    pub(super) fn collect_core_events(&mut self) {
        for event in self.dockspace.drain_events() {
            if self.host_effects.is_some()
                && let DockEvent::ViewportPlacementChanged { surface, placement } = event
                && let Some(hosted) = self.hosted_pop_outs.get_mut(&surface)
            {
                hosted.placement = Some(placement);
            }
            self.drained_events.push(event);
        }
    }

    pub(super) fn drain_core_outputs(&mut self) {
        self.reconcile_core_identity();
        self.collect_core_events();
        let effects = self.dockspace.drain_effects();
        self.apply_core_effects(effects);
    }

    fn apply_core_effects(&mut self, effects: Vec<DockEffect>) {
        let version = self.dockspace.version();
        if self.scroll_pruned_at != Some(version) {
            prune_node_map(&self.dockspace, &mut self.tab_scroll_offsets);
            self.scroll_pruned_at = Some(version);
        }
        self.discard_stale_cross_viewport_drop();
        for effect in effects {
            if let Some(effects) = &mut self.host_effects {
                effects.push(effect.clone());
            }
            match effect {
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    self.initial_pop_out_placements.insert(
                        surface,
                        placement.map_or(
                            InitialPopOutPlacement::DefaultSize,
                            InitialPopOutPlacement::Saved,
                        ),
                    );
                    self.set_pop_out_title(surface, title);
                }
                DockEffect::CloseSurface { surface } => {
                    if self.host_effects.is_none() {
                        self.hosted_pop_outs.remove(&surface);
                    }
                    if self
                        .pending_cross_viewport_drop
                        .as_ref()
                        .is_some_and(|drop| drop.surface == surface)
                    {
                        self.pending_cross_viewport_drop = None;
                        self.dockspace.cancel_drag();
                    }
                    if self
                        .middle_tab_press
                        .captured()
                        .is_some_and(|p| p.surface == surface)
                    {
                        self.middle_tab_press.cancel();
                    }
                    if self
                        .tab_press
                        .captured()
                        .or(self.tab_press.last_click())
                        .is_some_and(|p| p.target.surface == surface)
                    {
                        self.tab_press.cancel();
                    }
                    self.clear_surface_presentation(surface);
                    self.solve_buffers.remove(&surface);
                    self.retire_elevated_layers(surface);
                    self.surface_metrics.remove(&surface);
                    if let Some(viewport) = self
                        .surface_mounts
                        .remove(&surface)
                        .and_then(|m| m.viewport)
                        && !self
                            .surface_mounts
                            .values()
                            .any(|m| m.viewport == Some(viewport))
                    {
                        self.render_passes.remove(&viewport);
                    }
                    self.focused_nodes.remove(&surface);
                    self.focused_bare_panes.remove(&surface);
                    self.divider_hovers.remove(&surface);
                    self.pending_tab_reveals
                        .retain(|(sid, _), _| *sid != surface);
                    self.revealed_closes.retain(|(sid, _), _| *sid != surface);
                    self.used_tab_suffixes.retain(|(sid, _), _| *sid != surface);
                    self.pending_activate_surfaces.retain(|sid| *sid != surface);
                    self.pending_focus_items.remove(&surface);
                    self.pop_out_titles.remove(&surface);
                    self.initial_pop_out_placements.remove(&surface);
                    self.placement_sync.remove(&surface);
                    if self
                        .provisional
                        .as_ref()
                        .is_some_and(|p| p.surface() == surface)
                    {
                        self.provisional = None;
                        self.preview.release();
                    }
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    self.preview.release();
                    if let Some(source) = self.dockspace.active_drag_source() {
                        self.preview.acquire(&self.dockspace, source, None);
                    }
                    let title = title.unwrap_or_else(|| match &self.gesture {
                        Gesture::Drag { title, .. } => title.clone(),
                        _ => String::new(),
                    });
                    self.provisional = Some(ProvisionalViewportState::new(surface, bounds, title));
                }
                effect @ (DockEffect::MoveSurface { .. }
                | DockEffect::SetSurfaceVisible { .. }
                | DockEffect::SetSurfacePassthrough { .. }) => {
                    if let Some(prov) = &mut self.provisional
                        && let transition = prov.coordinator.apply_effect(&effect)
                    {
                        if transition == ProvisionalTransition::ReleasePreviewIfHidden {
                            self.preview.release();
                        } else if prov.coordinator.desired().visible
                            && matches!(
                                effect,
                                DockEffect::SetSurfaceVisible {
                                    surface,
                                    visible: true,
                                } if surface == prov.surface()
                            )
                        {
                            self.preview.release();
                            if let Some(source) = self.dockspace.active_drag_source() {
                                self.preview.acquire(&self.dockspace, source, None);
                            }
                        }
                    }
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    if let Some(initial) = self.initial_pop_out_placements.get_mut(&surface) {
                        *initial = InitialPopOutPlacement::Saved(placement);
                    } else if self.host_effects.is_none() {
                        let entry = self.placement_sync.entry(surface).or_default();
                        entry.sync.request(placement, false);
                        entry.restore_requested = false;
                    }
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    if self.host_effects.is_none() {
                        self.record_window_title(surface, title.as_deref());
                    }
                    self.set_pop_out_title(surface, title);
                }
                DockEffect::ActivateSurface { surface } => {
                    self.queue_managed_focus(surface);
                }
                DockEffect::FocusItem { surface, item } => {
                    self.queue_item_focus(surface, item);
                }
            }
        }
        if (matches!(self.gesture, Gesture::Drag { .. }) && !self.dockspace.is_dragging())
            || (matches!(self.gesture, Gesture::Resize { .. }) && !self.dockspace.is_resizing())
            || self
                .gesture
                .surface()
                .is_some_and(|sid| self.dockspace.surface_kind(sid).is_none())
        {
            if matches!(self.gesture, Gesture::External { .. }) {
                self.gestures.end_external_drag(&mut self.dockspace);
            }
            self.gesture = Gesture::Idle;
        }
    }

    fn record_window_title(&mut self, surface: SurfaceId, title: Option<&str>) {
        let item = self.title_item(surface);
        if let Some(window) = self.hosted_pop_outs.get_mut(&surface) {
            window.title = title.map(str::to_owned);
            window.title_item = item;
        }
    }

    fn set_pop_out_title(&mut self, surface: SurfaceId, title: Option<String>) {
        if let Some(title) = title {
            self.pop_out_titles.insert(surface, title);
        } else {
            self.pop_out_titles.remove(&surface);
        }
    }

    pub(super) fn queue_managed_focus(&mut self, surface: SurfaceId) {
        if self.host_effects.is_none() && !self.pending_activate_surfaces.contains(&surface) {
            self.pending_activate_surfaces.push(surface);
        }
    }

    fn apply_pending_pop_out_placement(
        &mut self,
        surface: SurfaceId,
        vid: ViewportId,
        ctx: &Context,
        fallback_bounds: Option<Rect>,
        host_reports_frames: bool,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) -> bool {
        let Some(pending) = self.placement_sync.get_mut(&surface) else {
            return false;
        };
        let Some(write) = pending.sync.pending() else {
            return false;
        };
        let placement = write.placement;
        #[cfg(feature = "native-multiview")]
        if let Some(handles) = handles {
            match apply_native_viewport_placement(vid, placement, handles) {
                NativePlacementUpdate::Applied(placement) => {
                    pending.sync.acknowledge(write, true);
                    pending.sync.seed_applied(placement, false);
                    let _ = self.dockspace.record_viewport_placement(surface, placement);
                    return true;
                }
                NativePlacementUpdate::Retry => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return true;
                }
                NativePlacementUpdate::Unavailable => {}
            }
        }
        let (minimized, maximized, frame_size) = ctx.input(|input| {
            let info = input.viewport();
            (
                info.minimized == Some(true),
                info.maximized == Some(true),
                info.outer_rect
                    .zip(info.inner_rect)
                    .filter(|(outer, inner)| {
                        outer.is_positive()
                            && outer.is_finite()
                            && inner.is_positive()
                            && inner.is_finite()
                    })
                    .map(|(outer, inner)| (outer.size() - inner.size()).max(Vec2::ZERO)),
            )
        });
        if !pending.restore_requested && (minimized || maximized) {
            ctx.send_viewport_cmd_to(vid, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(false));
            pending.restore_requested = true;
            ctx.request_repaint();
            return true;
        }
        // Wait until the decorated frame has been realized. While a correction is pending,
        // keep the saved outer bounds instead of recording the temporary inner-size hint.
        let frame_size = match frame_size {
            Some(frame_size) => frame_size,
            // Some integrations (e.g. Wayland) cannot report desktop window rectangles.
            // Preserve their size and presentation-state restore using the available geometry.
            None if !host_reports_frames && !minimized => Vec2::ZERO,
            None => return true,
        };
        let (pos, size, maximized) =
            placement_to_egui_rect(placement, EguiScale::current(ctx), fallback_bounds);
        ctx.send_viewport_cmd_to(vid, ViewportCommand::OuterPosition(pos));
        ctx.send_viewport_cmd_to(
            vid,
            ViewportCommand::InnerSize((size - frame_size).max(Vec2::splat(1.0))),
        );
        ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(maximized));
        pending.sync.acknowledge(write, true);
        if host_reports_frames
            && let Some(corrected) =
                EguiScale::current(ctx).placement(Rect::from_min_size(pos, size), placement.state)
        {
            let _ = self.dockspace.record_viewport_placement(surface, corrected);
        }
        true
    }

    fn record_pop_out_placement(
        &mut self,
        surface: SurfaceId,
        vid: ViewportId,
        ctx: &Context,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
            return;
        }
        let ppp = ctx.pixels_per_point();
        let previous = self.dockspace.surface_viewport_placement(surface);
        let egui_placement = || ctx.input(|i| viewport_placement_from_egui(i.viewport(), ppp));
        let mut fallback = || {
            let placement = egui_placement()?;
            let sync = &mut self.placement_sync.entry(surface).or_default().sync;
            // A native restore may have clamped or rescaled the desired placement.
            if let Some(previous) = previous
                && sync.applied().is_none_or(|w| w.placement != previous)
            {
                sync.seed_applied(previous, false);
            }
            sync.observe(placement, false)
                .or_else(|| previous.is_none().then_some(placement))
        };
        #[cfg(feature = "native-multiview")]
        let placement = match handles.and_then(|h| {
            native_viewport_placement(
                vid,
                ctx.input(|i| i.viewport().native_pixels_per_point.unwrap_or(ppp)),
                h,
            )
        }) {
            Some(ObservedPlacement::Ready(p)) => Some(p),
            Some(ObservedPlacement::StateOnly(state)) => previous
                .or_else(egui_placement)
                .map(|placement| placement.with_state(state)),
            Some(ObservedPlacement::Minimized) => None,
            None => fallback(),
        };
        #[cfg(not(feature = "native-multiview"))]
        let placement = {
            let _ = vid;
            fallback()
        };
        let Some(placement) = placement else {
            // Minimized window: preserve previously recorded normal placement untouched.
            return;
        };
        let _ = self.dockspace.record_viewport_placement(surface, placement);
    }

    pub(super) fn can_pop_out_from(&self, surface: SurfaceId, source: DragSource) -> bool {
        pop_out_leaves_open_item(&self.dockspace, surface, source)
    }
}

pub(super) fn embedded_window_layer(viewport: ViewportId) -> LayerId {
    LayerId::new(Order::Middle, Id::unique(viewport))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{DockLayout, DockNode, DockPolicy, LogicalPoint, TabKey};

    #[test]
    fn failed_closed_provisional_does_not_reacquire_or_leak_preview_mount() {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let prov_surface = SurfaceId::const_new::<99>();
        let bounds = PhysicalRect::new(100.0, 100.0, 320.0, 240.0).unwrap();

        let mut ws = EguiDockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([a, b])),
            DockPolicy::default(),
        )
        .unwrap();
        let tabs = ws.dockspace.item_location(a).unwrap().node;
        ws.dockspace
            .begin_drag(
                DragSource::Tab {
                    tabs,
                    key: TabKey::Item(a),
                },
                LogicalPoint::new(10.0, 10.0).unwrap(),
                None,
            )
            .unwrap();
        ws.drain_core_outputs();

        // Creating a provisional surface acquires the exclusive PreviewMount lease.
        ws.apply_core_effects(vec![DockEffect::CreateProvisionalSurface {
            surface: prov_surface,
            bounds,
            title: None,
        }]);
        assert_eq!(ws.preview.omit_source(), Some(a));
        assert!(ws.provisional.as_ref().unwrap().desired_visible());

        // Normal hide -> show cycle releases and re-acquires as expected.
        ws.apply_core_effects(vec![DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: false,
        }]);
        assert_eq!(ws.preview.omit_source(), None);
        ws.apply_core_effects(vec![DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: true,
        }]);
        assert_eq!(ws.preview.omit_source(), Some(a));

        // Latch fatal failure on ProvisionalCoordinator and release preview.
        {
            let prov = ws.provisional.as_mut().unwrap();
            let target = prov
                .coordinator
                .pending_target()
                .expect("initial target pending");
            assert_eq!(
                prov.coordinator.record_apply_result(target, false, true),
                ProvisionalTransition::FailClosed
            );
        }
        ws.preview.release();
        assert!(!ws.provisional.as_ref().unwrap().desired_visible());
        assert_eq!(ws.preview.omit_source(), None);
        assert_eq!(ws.preview.live_item(), None);

        // SetSurfaceVisible(true) after fail-closed must NOT re-acquire PreviewMount.
        ws.apply_core_effects(vec![DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: true,
        }]);
        assert!(!ws.provisional.as_ref().unwrap().desired_visible());
        assert_eq!(ws.preview.omit_source(), None);
        assert_eq!(ws.preview.live_item(), None);

        // Followed by SetSurfaceVisible(false) leaves PreviewMount completely clean.
        ws.apply_core_effects(vec![DockEffect::SetSurfaceVisible {
            surface: prov_surface,
            visible: false,
        }]);
        assert!(!ws.provisional.as_ref().unwrap().desired_visible());
        assert_eq!(ws.preview.omit_source(), None);
        assert_eq!(ws.preview.live_item(), None);
    }
}
