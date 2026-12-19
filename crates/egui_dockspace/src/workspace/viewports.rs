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
    NativePlacementResult, NativePlacementUpdate, NativeViewportHandles,
    apply_native_viewport_placement, native_viewport_placement,
};
use crate::pane::PaneViewer;
use dockspace::{
    CloseScope, DockEffect, DockEvent, DragSource, ItemId, PhysicalRect, SurfaceId, SurfaceKind,
    TabKey, ViewportPlacement, ViewportWindowState,
};
use dockspace_chrome::{ContentSlotSpec, HeaderActionId, HeaderActionSlot, SolvedHeader};
use egui::{
    Context, CursorIcon, FontId, Id, LayerId, Layout, Order, PointerButton, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, ViewportCommand, ViewportId,
};
#[cfg(feature = "native-multiview")]
use std::time::Duration;

#[derive(Clone, Debug)]
pub(super) struct ProvisionalViewportState {
    pub(super) surface: SurfaceId,
    pub(super) bounds: PhysicalRect,
    pub(super) title: String,
    pub(super) preview_item: Option<ItemId>,
    pub(super) visible: bool,
    #[cfg(feature = "native-multiview")]
    pub(super) native_configured: bool,
}

#[derive(Clone, Copy)]
pub(super) struct PendingPopOutPlacement {
    pub(super) placement: ViewportPlacement,
    restore_requested: bool,
}

// Windows actually mounted or handed to the host. Queued opens can still be
// superseded by another reset before the host consumes them.
pub(super) struct HostedPopOut {
    mount: Option<SurfaceMount>,
    placement: Option<ViewportPlacement>,
    title: Option<String>,
    title_item: Option<ItemId>,
}

impl PendingPopOutPlacement {
    fn new(placement: ViewportPlacement) -> Self {
        Self {
            placement,
            restore_requested: false,
        }
    }
}

impl EguiDockWorkspace {
    pub(super) fn pop_out_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.dockspace
            .surfaces()
            .into_iter()
            .filter(|&sid| self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut))
    }

    pub(super) fn show_pop_out(
        &mut self,
        sid: SurfaceId,
        index: usize,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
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
            self.pending_placement_updates
                .insert(sid, PendingPopOutPlacement::new(placement));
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
            if let Some(pending) = self.pending_placement_updates.remove(&sid) {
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
            ctx.show_viewport_immediate(vid, builder, |pop_ui, _| {
                self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                let monitor = fallback_bounds.map(|rect| {
                    rect / (EguiScale::current(pop_ui.ctx()).units() / host_scale.units()) as f32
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
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        Some(vid),
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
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
            let prov_vid = self.viewport_id(prov.surface);
            if ctx.embed_viewports() {
                if prov.visible {
                    ctx.show_viewport_immediate(
                        prov_vid,
                        provisional_viewport_builder(
                            prov.bounds,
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
                let native_managed = handles.is_some() && prov.native_configured;
                #[cfg(not(feature = "native-multiview"))]
                let native_managed = false;
                let builder = provisional_viewport_builder(
                    prov.bounds,
                    &prov.title,
                    prov.visible,
                    EguiScale::current(ctx).units(),
                    native_managed,
                );
                ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, class| {
                    #[cfg(feature = "native-multiview")]
                    if class != egui::ViewportClass::EmbeddedWindow
                        && let Some(handles) = handles
                        && let Some(state) = &mut self.provisional
                    {
                        state.native_configured = handles.update_provisional_window(
                            prov_vid,
                            state.bounds,
                            state.visible,
                            state.native_configured,
                        );
                    }
                    let _ = class;
                    self.render_provisional(&prov, ghost_ui, viewer);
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
        if !prov.visible
            || prov
                .preview_item
                .is_some_and(|item| !self.mark_item_rendered(ui.ctx(), item))
        {
            return;
        }
        let style = self.resolve_style(prov.surface, ui.visuals());
        let rect = ui.available_rect_before_wrap();
        if rect.width() <= 4.0 || rect.height() <= 4.0 {
            return;
        }
        let fill = if prov.preview_item.is_some() {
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
                .id_salt(self.widget_id(("provisional", prov.surface)))
                .max_rect(inner)
                .layout(Layout::top_down(egui::Align::Min)),
        );
        content.set_clip_rect(inner.intersect(ui.clip_rect()));
        viewer.provisional_preview_ui(&mut content, &prov.title, prov.preview_item);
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
            let _ = self.request_close(scope, viewer);
        }
        if interactive && drag.dragged_by(PointerButton::Primary) {
            drag.drag_delta()
        } else {
            Vec2::ZERO
        }
    }

    fn title_item(&self, surface: SurfaceId) -> Option<ItemId> {
        self.dockspace.active_items(surface).into_iter().next()
    }

    pub(super) fn surviving_pop_out(&self, surface: SurfaceId) -> bool {
        self.hosted_pop_outs.contains_key(&surface)
            && self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut)
    }

    pub(super) fn record_hosted_window(&mut self, surface: SurfaceId) {
        match self.dockspace.surface_kind(surface) {
            Some(SurfaceKind::Provisional) => self.hosted_provisional = Some(surface),
            Some(SurfaceKind::PopOut) => {
                let placement = self.dockspace.surface_viewport_placement(surface);
                let mount = self.surface_mounts.get(&surface).copied();
                if let Some(hosted) = self.hosted_pop_outs.get_mut(&surface) {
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
                self.hosted_pop_outs.insert(
                    surface,
                    HostedPopOut {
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
                    self.hosted_provisional.take_if(|sid| *sid == surface);
                }
                DockEffect::OpenSurface { surface, .. }
                | DockEffect::UpdateSurfacePlacement { surface, .. }
                | DockEffect::UpdateSurfaceTitle { surface, .. }
                | DockEffect::CreateProvisionalSurface { surface, .. } => {
                    self.hosted_pop_outs.remove(&surface);
                    self.record_hosted_window(surface);
                }
                _ => {}
            }
        }
    }

    pub(super) fn reconcile_viewports(&mut self) {
        // Reset effects describe the previous core tree, which can differ from
        // the windows the host saw. Rebuild the diff from the durable surfaces.
        self.collect_core_events();
        let mut focus = self.dockspace.drain_effects();
        focus.retain(|effect| match *effect {
            DockEffect::FocusItem { surface, item } => self
                .dockspace
                .item_location(item)
                .is_some_and(|location| location.visible && location.surface == surface),
            DockEffect::ActivateSurface { surface } => {
                self.dockspace.surface_kind(surface).is_some()
            }
            _ => false,
        });
        self.provisional = None;
        self.pop_out_titles.clear();
        self.initial_pop_out_placements.clear();
        let pending = std::mem::take(&mut self.pending_placement_updates);
        let mut mounts = std::mem::take(&mut self.surface_mounts);
        let primary_mount = mounts.remove(&self.bound_primary);
        mounts.retain(|&sid, _| self.surviving_pop_out(sid));
        self.bound_primary = self.dockspace.primary_surface();
        if let Some(mount) = primary_mount {
            mounts.insert(self.bound_primary, mount);
        }
        self.surface_mounts = mounts;

        if let Some(effects) = &mut self.host_effects {
            effects.clear();
            if let Some(surface) = self.hosted_provisional {
                effects.push(DockEffect::CloseSurface { surface });
            }
            for (&surface, hosted) in &self.hosted_pop_outs {
                if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
                    effects.push(DockEffect::CloseSurface { surface });
                } else if let Some(mount) = hosted.mount {
                    self.surface_mounts.insert(surface, mount);
                }
            }
        } else {
            // Immediate viewports retire when omitted from the next show pass.
            self.hosted_pop_outs.retain(|&surface, _| {
                self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut)
            });
        }

        self.dockspace.emit_open_pop_out_effects();
        for effect in self.dockspace.drain_effects() {
            let DockEffect::OpenSurface {
                surface,
                placement,
                title,
            } = effect
            else {
                continue;
            };
            self.set_pop_out_title(surface, title.clone());
            let Some(previous) = self.hosted_pop_outs.get_mut(&surface) else {
                self.initial_pop_out_placements.insert(
                    surface,
                    placement.map_or(
                        InitialPopOutPlacement::DefaultSize,
                        InitialPopOutPlacement::Saved,
                    ),
                );
                if let Some(effects) = &mut self.host_effects {
                    effects.push(DockEffect::OpenSurface {
                        surface,
                        placement,
                        title,
                    });
                }
                continue;
            };
            let title_changed = previous.title != title
                || (title.is_none()
                    && previous.title_item
                        != self.dockspace.active_items(surface).into_iter().next());
            if let Some(effects) = &mut self.host_effects
                && title_changed
            {
                effects.push(DockEffect::UpdateSurfaceTitle { surface, title });
            }
            if let Some(placement) = placement {
                if previous.placement != Some(placement) || pending.contains_key(&surface) {
                    if let Some(effects) = &mut self.host_effects {
                        effects.push(DockEffect::UpdateSurfacePlacement { surface, placement });
                    } else {
                        self.pending_placement_updates
                            .insert(surface, PendingPopOutPlacement::new(placement));
                    }
                }
            } else {
                // No placement means relinquish the old correction and let the
                // host report its current frame. There is no move to send.
                previous.placement = None;
            }
        }
        self.apply_core_effects(focus);
    }

    fn collect_core_events(&mut self) {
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
                    self.middle_tab_press
                        .take_if(|press| press.surface == surface);
                    self.last_layouts.remove(&surface);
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
                    self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
                    self.pending_tab_reveals
                        .retain(|(sid, _), _| *sid != surface);
                    self.revealed_closes.retain(|(sid, _), _| *sid != surface);
                    self.used_tab_suffixes.retain(|(sid, _), _| *sid != surface);
                    self.pending_activate_surfaces.retain(|sid| *sid != surface);
                    self.pending_focus_items.remove(&surface);
                    self.pop_out_titles.remove(&surface);
                    self.initial_pop_out_placements.remove(&surface);
                    self.pending_placement_updates.remove(&surface);
                    if self
                        .provisional
                        .as_ref()
                        .is_some_and(|p| p.surface == surface)
                    {
                        self.provisional = None;
                    }
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    self.provisional = Some(ProvisionalViewportState {
                        surface,
                        bounds,
                        title: title.unwrap_or_else(|| match &self.gesture {
                            Gesture::Drag { title, .. } => title.clone(),
                            _ => String::new(),
                        }),
                        preview_item: self.provisional_preview_item(),
                        visible: true,
                        #[cfg(feature = "native-multiview")]
                        native_configured: false,
                    });
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.bounds = bounds;
                    }
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    if let Some(initial) = self.initial_pop_out_placements.get_mut(&surface) {
                        *initial = InitialPopOutPlacement::Saved(placement);
                    } else {
                        self.pending_placement_updates
                            .insert(surface, PendingPopOutPlacement::new(placement));
                    }
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    self.set_pop_out_title(surface, title);
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.visible = visible;
                    }
                }
                DockEffect::SetSurfacePassthrough { .. } => {}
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
            self.gesture = Gesture::Idle;
        }
    }

    fn provisional_preview_item(&self) -> Option<ItemId> {
        let mut visible = self
            .drag_source_items()
            .into_iter()
            .filter(|item| self.dockspace.is_item_open(*item));
        let first = visible.next()?;
        visible.next().is_none().then_some(first)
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
        let Some(pending) = self.pending_placement_updates.get_mut(&surface) else {
            return false;
        };
        let placement = pending.placement;
        #[cfg(feature = "native-multiview")]
        if let Some(handles) = handles {
            match apply_native_viewport_placement(vid, placement, handles) {
                NativePlacementUpdate::Applied(placement) => {
                    self.pending_placement_updates.remove(&surface);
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
        self.pending_placement_updates.remove(&surface);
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
        let fallback = || {
            egui_placement().map(|placement| {
                if placement.state == ViewportWindowState::Maximized {
                    previous
                        .unwrap_or(placement)
                        .with_state(ViewportWindowState::Maximized)
                } else {
                    placement
                }
            })
        };
        #[cfg(feature = "native-multiview")]
        let placement = match handles.map_or(NativePlacementResult::Unavailable, |h| {
            native_viewport_placement(
                vid,
                ctx.input(|i| i.viewport().native_pixels_per_point.unwrap_or(ppp)),
                h,
            )
        }) {
            NativePlacementResult::Ready(p) => Some(p),
            NativePlacementResult::StateOnly(state) => previous
                .or_else(egui_placement)
                .map(|placement| placement.with_state(state)),
            NativePlacementResult::Minimized => None,
            NativePlacementResult::Unavailable => fallback(),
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
        if self.dockspace.can_pop_out(source).is_err() {
            return false;
        }
        if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
            return true;
        }
        let visible = |item: &ItemId| self.dockspace.is_item_open(*item);
        let moved = match source {
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => usize::from(visible(&item)),
            DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            }
            | DragSource::Pane(node)
            | DragSource::Tabs(node) => self
                .dockspace
                .items_in_node(node)
                .iter()
                .filter(|item| visible(item))
                .count(),
            DragSource::Floating(id) => {
                self.dockspace.floating_root(surface, id).map_or(0, |root| {
                    self.dockspace
                        .items_in_root(root)
                        .iter()
                        .filter(|item| visible(item))
                        .count()
                })
            }
            DragSource::Root(root) => self
                .dockspace
                .items_in_root(root)
                .iter()
                .filter(|item| visible(item))
                .count(),
        };
        self.dockspace
            .all_items()
            .into_iter()
            .filter(|&item| {
                self.dockspace
                    .item_location(item)
                    .is_some_and(|location| location.surface == surface && location.visible)
            })
            .take(moved + 1)
            .count()
            > moved
    }
}

pub(super) fn embedded_window_layer(viewport: ViewportId) -> LayerId {
    LayerId::new(Order::Middle, Id::unique(viewport))
}
