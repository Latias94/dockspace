//! Surface frame orchestration, layout solving, and presented hit testing.

use super::EguiDockWorkspace;
use super::focus::{FocusTarget, allows_workspace_interaction};
use super::gestures::{Gesture, PointerSample, any_pointer_press};
use super::paint::{logical_bounds, to_local_point};
use super::tab_bar::{TabBar, drawer_for_tabs, tab_header_clip};
#[cfg(feature = "native-multiview")]
use crate::multiview::NativeViewportHandles;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
#[cfg(feature = "motion")]
use dockspace::MotionFrame;
use dockspace::{
    ChromeInsets, ContainerChromeKind, ContainerChromeQuery, FloatingChromeQuery, FloatingId,
    ItemId, LayoutConfig, LayoutMetrics, LogicalPoint, NodeId, PaneSizing, SurfaceHitOwner,
    SurfaceId, SurfaceLayout,
};
use dockspace_chrome::TabStripHit;
use dockspace_host::SurfaceUnzoomFallbackPolicy;
use egui::{
    Context, CornerRadius, LayerId, PointerButton, Pos2, Rect, Sense, Ui, Vec2, ViewportId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

// A raise can reorder floating trees, and viewer sizing can change between solves.
fn same_tab_geometries(before: &SurfaceLayout, after: &SurfaceLayout) -> bool {
    if before.all_tabs().eq(after.all_tabs()) {
        return true;
    }
    let mut tabs: BTreeMap<_, _> = before.all_tabs().map(|tabs| (tabs.node, tabs)).collect();
    after
        .all_tabs()
        .all(|current| tabs.remove(&current.node) == Some(current))
        && tabs.is_empty()
}

#[derive(Clone, Copy)]
pub(super) struct SurfaceMount {
    pub(super) viewport: Option<ViewportId>,
    version: u64,
    pub(super) rect: Rect,
    pub(super) clip: Rect,
    pub(super) layer: LayerId,
    pub(super) allows_interaction: bool,
    pub(super) pixels_per_point: f32,
    #[cfg(feature = "native-multiview")]
    pub(super) native_pixels_per_point: Option<f32>,
    #[cfg(feature = "native-multiview")]
    pub(super) focused: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PresentedPress {
    pub(super) accessible: bool,
    pub(super) floating: Option<FloatingId>,
    pub(super) focus: Option<FocusTarget>,
    pub(super) tab_hit: Option<(NodeId, TabStripHit)>,
    pub(super) owner: Option<SurfaceHitOwner>,
}

#[derive(Default)]
pub(super) struct ViewportPass {
    number: u64,
    rendered_items: BTreeSet<ItemId>,
}

pub(super) struct ViewerMetrics<'a, V: PaneViewer> {
    pub(super) viewer: &'a V,
    pub(super) metrics: &'a crate::EguiDockMetrics,
}

impl<V: PaneViewer> LayoutMetrics for ViewerMetrics<'_, V> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.viewer.sizing(item)
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, _config: &LayoutConfig) -> ChromeInsets {
        let header_height = if matches!(query.kind, ContainerChromeKind::TabsWithBar) {
            f64::from(self.metrics.tab_bar_height)
        } else {
            0.0
        };
        let b = f64::from(self.metrics.border_width);
        ChromeInsets {
            header_height,
            top: b,
            bottom: b,
            left: b,
            right: b,
        }
    }

    fn floating_title_height(
        &self,
        _query: FloatingChromeQuery<'_>,
        _config: &LayoutConfig,
    ) -> f64 {
        f64::from(self.metrics.floating_title_height)
    }
}

impl EguiDockWorkspace {
    pub(super) fn render_surface_internal(
        &mut self,
        surface: SurfaceId,
        viewport: Option<ViewportId>,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let ctx = ui.ctx().clone();
        self.flush_stale_elevated_layers(&ctx);
        let style = self.resolve_style(surface, ui.visuals());
        let avail = ui.available_rect_before_wrap();
        let interactive = allows_workspace_interaction(ui);
        self.check_gesture_input(surface, &ctx, interactive);
        let any_press = any_pointer_press(&ctx);
        let metrics_changed = self.metrics_changed(surface, &style);
        let presented_press = any_press
            .and_then(|pos| self.presented_press(surface, pos, avail, ui, metrics_changed));
        self.prepare_metrics(surface, &style);
        // During a live drag the static targeting frame validates the previous geometry
        // before consuming its strips. The final paint solve records the new overlay.
        let reuse = matches!(self.gesture, Gesture::Drag { surface: id, .. } if id == surface)
            && self.pending_cross_viewport_drop.is_none()
            && interactive
            && self.surface_mounts.get(&surface).is_some_and(|m| {
                m.version == self.dockspace.version() && m.rect == avail && m.viewport == viewport
            });
        self.remember_surface_mount(surface, viewport, ui);
        if self
            .tab_press
            .captured()
            .is_some_and(|press| press.target.surface == surface)
            && (!interactive
                || ctx.input(|input| {
                    !input.focused
                        || input.viewport().focused == Some(false)
                        || input.pointer.button_pressed(PointerButton::Primary)
                }))
        {
            self.tab_press.cancel();
        }
        if self
            .middle_tab_press
            .captured()
            .is_some_and(|press| press.surface == surface)
            && (!interactive
                || ctx.input(|input| {
                    !input.focused
                        || input.viewport().focused == Some(false)
                        || input.pointer.button_pressed(PointerButton::Middle)
                        || (!input.pointer.button_down(PointerButton::Middle)
                            && !input.pointer.button_clicked(PointerButton::Middle))
                }))
        {
            self.middle_tab_press.cancel();
        }
        if !interactive {
            if self
                .overflow_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            {
                self.dismiss_overflow_menu(&ctx);
            }
            if self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            {
                self.dismiss_context_menu(&ctx);
            }
        }
        let incoming = self
            .pending_cross_viewport_drop
            .take_if(|drop| drop.surface == surface);
        if avail.width() < 1.0 || avail.height() < 1.0 {
            self.clear_surface_presentation(surface);
            if incoming.is_some() || self.gesture.surface() == Some(surface) {
                self.cancel_active_gestures();
            }
            self.clear_elevated_layers(surface, &ctx);
            return;
        }
        ui.allocate_rect(avail, Sense::hover());
        let backdrop = style.theme.surfaces.backdrop;
        if backdrop.a() != 0 {
            ui.painter()
                .rect_filled(avail, CornerRadius::ZERO, backdrop);
        }

        let now = Duration::from_secs_f64(ctx.input(|i| i.time.max(0.0)));
        let cached = self
            .last_layouts
            .get(&surface)
            .filter(|layout| reuse && layout.direction == self.direction)
            .cloned();
        let Some(mut solved) =
            cached.or_else(|| self.solve_layout(surface, avail, now, &style, viewer))
        else {
            if incoming.is_some() || self.gesture.surface() == Some(surface) {
                self.cancel_active_gestures();
            }
            self.clear_elevated_layers(surface, &ctx);
            return;
        };
        let mut tab_bars = self.prepare_surface(&solved, ui, &style, viewer);
        let finished_drop = incoming.is_some_and(|drop| {
            self.confirm_cross_viewport_drop(
                drop,
                &ctx,
                now,
                &ViewerMetrics {
                    viewer,
                    metrics: &style.metrics,
                },
            )
        });

        let pressed_float = presented_press.map_or_else(
            || {
                any_press
                    .and_then(|pos| self.dock_point(surface, pos, &ctx))
                    .and_then(|point| self.visible_float_at(&solved, point))
                    .map(|floating| floating.id)
            },
            |press| press.floating,
        );
        let lifted = matches!(self.gesture, Gesture::Idle)
            && pressed_float
                .is_some_and(|id| self.dockspace.bring_floating_to_front(surface, id) == Ok(true));
        let observing_gesture = self.gesture.surface() == Some(surface);
        if observing_gesture && self.pending_cross_viewport_drop.is_none() {
            self.step_active_gestures(
                surface,
                avail,
                now,
                ui,
                &style,
                viewer,
                &mut tab_bars,
                #[cfg(feature = "native-multiview")]
                handles,
            );
            if self.dockspace.poll_timers(now) {
                self.drain_core_outputs();
                ctx.request_repaint();
            }
        }
        let demand = dockspace_host::timing::FrameDemand::from_frame(&self.dockspace, &solved);
        if let Some(deadline) = demand.next_deadline {
            ctx.request_repaint_after(deadline.saturating_sub(now));
        }
        if finished_drop || lifted || observing_gesture {
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_elevated_layers(surface, &ctx);
                return;
            };
            if same_tab_geometries(&solved, &current) {
                self.sync_elevated_layers(&current, ui);
                self.store_last_layout(surface, current.clone());
            } else {
                tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            }
            self.replace_solved_layout(surface, &mut solved, current);
        }

        let pointer_pos = PointerSample::read(&ctx).pos;
        self.update_focus(&solved, any_press, presented_press, ui);
        let shortcut_version = self.dockspace.version();
        let shortcut_handled = self.handle_tab_shortcuts(&solved, any_press, ui, viewer);
        if self.dockspace.version() != shortcut_version {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_elevated_layers(surface, &ctx);
                return;
            };
            tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            self.replace_solved_layout(surface, &mut solved, current);
            self.update_focus(&solved, None, None, ui);
        } else if shortcut_handled {
            ctx.request_repaint();
            tab_bars = self.prepare_surface(&solved, ui, &style, viewer);
        }
        let interaction_pos = any_press
            .or_else(|| ctx.input(|input| input.pointer.press_origin()))
            .or(pointer_pos);
        let owner = presented_press.map_or_else(
            || {
                interaction_pos
                    .and_then(|pos| interaction_owner(&solved, to_local_point(pos, avail)))
            },
            |press| press.owner,
        );
        let elevated = matches!(
            owner,
            Some(SurfaceHitOwner::IslandEdge(_) | SurfaceHitOwner::Floating(_))
        );
        let occluded = !interactive
            || presented_press.map_or_else(
                || interaction_pos.is_some_and(|pos| self.dock_point(surface, pos, &ctx).is_none()),
                |press| !press.accessible,
            );
        let popup_occludes = pointer_pos.is_some_and(|pos| self.popup_covers(surface, pos));

        // Block scroll & zoom gestures from leaking into underlying pane scroll areas during active
        // gestures or when an open popup menu sits under the pointer (preserving wheel delta for
        // tall overflow menus so they scroll cleanly without scrolling panes underneath).
        let mut popup_wheel_y = 0.0_f32;
        if self.gesture.blocks_widgets() {
            ctx.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events.retain(|e| {
                    !matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))
                });
            });
        } else if popup_occludes {
            ctx.input_mut(|i| {
                popup_wheel_y = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events.retain(|e| {
                    !matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))
                });
            });
        }

        let version = self.dockspace.version();
        let was_resizing = self.dockspace.is_resizing();
        let was_dragging = self.dockspace.active_drag_source().is_some();
        // Bound the repaint to our own chrome, leaving earlier host widgets intact.
        let base = ui.layer_id();
        let paint_end =
            || ctx.graphics(|graphics| graphics.get(base).map_or(0, |list| list.next_idx().0));
        let start = paint_end();
        self.chrome_states
            .entry(surface)
            .or_default()
            .clear_actions();
        self.render_base_chrome(
            &solved,
            avail,
            occluded || elevated,
            presented_press,
            ui,
            &style,
            viewer,
            &tab_bars,
        );
        let end = paint_end();
        for dock in solved.edge_docks.iter().filter(|dock| dock.is_island()) {
            let blocked = occluded || (elevated && owner != Some(dock.owner()));
            self.render_edge_dock(
                surface,
                avail,
                dock,
                blocked,
                presented_press,
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        for (rank, fl) in solved.contained.iter().enumerate() {
            let blocked =
                occluded || matches!(owner, Some(SurfaceHitOwner::Floating(id)) if id != fl.id);
            if !self.is_dragged_float(fl.id) {
                self.render_floating(
                    surface,
                    avail,
                    fl,
                    rank,
                    blocked,
                    presented_press,
                    ui,
                    &style,
                    viewer,
                    &tab_bars,
                );
            }
        }

        if interactive {
            self.finish_tab_click(&solved, &ctx, viewer);
        }
        if !ctx.input(|input| input.pointer.primary_down()) {
            // A complete click may have armed a drag after this pass stepped gestures.
            if matches!(self.gesture, Gesture::Armed(_)) && self.gesture.surface() == Some(surface)
            {
                self.gesture = Gesture::Idle;
            }
            if self
                .tab_press
                .captured()
                .is_some_and(|p| p.target.surface == surface)
            {
                self.tab_press.cancel();
            }
        }
        self.render_overflow_menu(surface, avail, &solved, popup_wheel_y, ui, &style, viewer);
        self.render_context_menu(surface, &solved, popup_wheel_y, ui, &style, viewer);
        self.drain_core_outputs();
        self.flush_stale_elevated_layers(&ctx);
        if self.dockspace.version() != version
            || self.dockspace.is_resizing() != was_resizing
            || self.dockspace.active_drag_source().is_some() != was_dragging
        {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_elevated_layers(surface, &ctx);
                return;
            };
            let bars = self.prepare_surface(&current, ui, &style, viewer);
            self.sync_overflow_popup(surface, avail, &current, ui, viewer);
            // A restore or mode switch can move the same focused header to another
            // layer within this pass. Retire the old paint before drawing its new owner.
            if solved.zoomed != current.zoomed
                || solved.main_bounds != current.main_bounds
                || solved.main != current.main
                || solved
                    .edge_docks
                    .iter()
                    .filter(|dock| !dock.is_island())
                    .ne(current.edge_docks.iter().filter(|dock| !dock.is_island()))
            {
                ctx.graphics_mut(|graphics| {
                    let list = graphics.entry(base);
                    for index in start..end {
                        list.reset_shape(egui::layers::ShapeIdx(index));
                    }
                });
                self.render_base_chrome(&current, avail, true, None, ui, &style, viewer, &bars);
            }
            if solved.edge_docks != current.edge_docks {
                for dock in solved.edge_docks.iter().filter(|d| d.is_island()) {
                    Self::clear_layer_paint(
                        &ctx,
                        self.island_layer(surface, dock.side, ui.layer_id()),
                    );
                }
                for dock in current.edge_docks.iter().filter(|d| d.is_island()) {
                    self.render_edge_dock(
                        surface, avail, dock, true, None, ui, &style, viewer, &bars,
                    );
                }
            }
            let floats_changed = solved.contained != current.contained
                || self.dockspace.active_drag_source().is_some() != was_dragging;
            if floats_changed {
                // Keep floating chrome, z-order, and titlebar hit bounds synchronized with pane
                // bodies when a floating move/resize, unzoom, or menu action mutates `contained`.
                self.chrome_states
                    .entry(surface)
                    .or_default()
                    .clear_actions();
                for rank in 0..solved.contained.len() {
                    Self::clear_layer_paint(
                        &ctx,
                        self.floating_layer(surface, rank, ui.layer_id()),
                    );
                }
                for (rank, frame) in current.contained.iter().enumerate() {
                    if !self.is_dragged_float(frame.id) {
                        self.render_floating(
                            surface, avail, frame, rank, true, None, ui, &style, viewer, &bars,
                        );
                    }
                }
            }
            self.replace_solved_layout(surface, &mut solved, current);
        }
        self.render_surface_contents(&solved, avail, ui, &style, viewer);
        if interactive && let Some(overlay) = &solved.overlay {
            self.render_overlay(&solved, avail, overlay, ui, &style);
        }
        // The source pass has completed without mounting the leased pane, including
        // when the source tree is clipped or the dragged floating layer is omitted.
        if let Some(item) = self.preview.omit_source()
            && let Some(source) = self.dockspace.active_drag_source()
            && self
                .dockspace
                .drag_source_surface(source)
                .is_ok_and(|id| id == surface)
        {
            self.preview.source_unmounted(item);
        }
        match self.gesture {
            Gesture::Drag { .. } => self.render_drag_feedback(&solved, avail, ui, &style),
            Gesture::Resize { cursor, .. } => ctx.set_cursor_icon(cursor),
            _ => {}
        }
        if !ctx.input(|input| input.pointer.button_down(PointerButton::Middle))
            && self
                .middle_tab_press
                .captured()
                .is_some_and(|p| p.surface == surface)
        {
            self.middle_tab_press.cancel();
        }
        if self
            .divider_hovers
            .get(&surface)
            .is_some_and(|hover| hover.pass != ctx.cumulative_pass_nr())
        {
            self.divider_hovers.remove(&surface);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_base_chrome(
        &mut self,
        solved: &SurfaceLayout,
        avail: Rect,
        blocked: bool,
        press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        for dock in solved.edge_docks.iter().filter(|dock| !dock.is_island()) {
            self.render_edge_dock(
                solved.surface,
                avail,
                dock,
                blocked,
                press,
                ui,
                style,
                viewer,
                bars,
            );
        }
        if let Some(tree) = &solved.main {
            self.render_tree_chrome(
                solved.surface,
                avail,
                tree,
                blocked,
                press,
                ui,
                style,
                viewer,
                bars,
            );
        }
        self.render_surface_splitters_and_junctions(avail, solved, blocked, ui, style, viewer);
    }

    pub(super) fn remember_surface_mount(
        &mut self,
        surface: SurfaceId,
        viewport: Option<ViewportId>,
        ui: &Ui,
    ) {
        let rect = ui.available_rect_before_wrap();
        self.surface_mounts.insert(
            surface,
            SurfaceMount {
                viewport,
                version: self.dockspace.version(),
                rect,
                clip: rect.intersect(ui.clip_rect()),
                layer: ui.layer_id(),
                allows_interaction: allows_workspace_interaction(ui),
                pixels_per_point: ui.ctx().pixels_per_point(),
                #[cfg(feature = "native-multiview")]
                native_pixels_per_point: ui
                    .ctx()
                    .input(|input| input.viewport().native_pixels_per_point),
                #[cfg(feature = "native-multiview")]
                focused: ui
                    .ctx()
                    .input(|input| input.viewport().focused.unwrap_or(true)),
            },
        );
        self.record_hosted_window(surface);
    }

    fn recycle_layout_rc(&mut self, surface: SurfaceId, layout: Rc<SurfaceLayout>) {
        if self.dockspace.surface_kind(surface).is_some()
            && let Some(prev) = Rc::into_inner(layout)
        {
            let buffers = self.solve_buffers.entry(surface).or_default();
            if buffers.layout().is_none() {
                buffers.recycle_layout(prev);
            }
        }
    }

    pub(super) fn clear_surface_presentation(&mut self, surface: SurfaceId) {
        if let Some(layout) = self.last_layouts.remove(&surface) {
            self.recycle_layout_rc(surface, layout);
        }
        self.last_tab_selections.remove(&surface);
        self.chrome_states.remove(&surface);
        self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
        if self
            .tab_press
            .captured()
            .is_some_and(|press| press.target.surface == surface)
        {
            self.tab_press.cancel();
        }
        if self
            .middle_tab_press
            .captured()
            .is_some_and(|press| press.surface == surface)
        {
            self.middle_tab_press.cancel();
        }
    }

    fn store_last_layout(&mut self, surface: SurfaceId, layout: Rc<SurfaceLayout>) {
        if let Some(evicted) = self.last_layouts.insert(surface, layout) {
            self.recycle_layout_rc(surface, evicted);
        }
    }

    fn replace_solved_layout(
        &mut self,
        surface: SurfaceId,
        slot: &mut Rc<SurfaceLayout>,
        next: Rc<SurfaceLayout>,
    ) {
        let old = std::mem::replace(slot, next);
        self.recycle_layout_rc(surface, old);
    }

    fn solve_layout(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) -> Option<std::rc::Rc<SurfaceLayout>> {
        let solved = self.try_solve_layout(surface, avail, now, style, viewer);
        if solved.is_none() {
            self.clear_surface_presentation(surface);
        }
        solved
    }

    fn try_solve_layout(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) -> Option<std::rc::Rc<SurfaceLayout>> {
        self.dockspace.surface_kind(surface)?;
        let metrics = ViewerMetrics {
            viewer,
            metrics: &style.metrics,
        };
        let bounds = logical_bounds(avail);
        #[cfg(feature = "motion")]
        let motion = self.effective_motion_enabled().then_some(MotionFrame {
            now,
            settings: self.motion_settings,
            preference: self.motion_preference,
        });
        #[cfg(not(feature = "motion"))]
        let _ = now;
        let buffers = self.solve_buffers.entry(surface).or_default();
        if buffers.layout().is_none()
            && self
                .last_layouts
                .get(&surface)
                .is_some_and(|rc| Rc::strong_count(rc) == 1)
            && let Some(prev) = self.last_layouts.remove(&surface).and_then(Rc::into_inner)
        {
            buffers.recycle_layout(prev);
        }
        #[cfg(feature = "motion")]
        let solve_res = if let Some(frame) = motion {
            self.dockspace.solve_frame_animated_into(
                surface,
                bounds,
                self.direction,
                &metrics,
                frame,
                buffers,
            )
        } else {
            self.dockspace
                .solve_frame_into(surface, bounds, self.direction, &metrics, buffers)
        };
        #[cfg(not(feature = "motion"))]
        let solve_res =
            self.dockspace
                .solve_frame_into(surface, bounds, self.direction, &metrics, buffers);
        solve_res.ok()?;
        let mut solved = buffers.take_layout()?;
        if solved.zoomed.is_some()
            && solved.all_panes().next().is_none()
            && self.dockspace.unzoom(surface) == Ok(true)
        {
            // A persistent central tab group can outlive the last pane that was zoomed.
            buffers.recycle_layout(solved);
            self.dockspace
                .solve_frame_into(surface, bounds, self.direction, &metrics, buffers)
                .ok()?;
            solved = buffers.take_layout()?;
        }
        let fallback_bounds = match self.surface_unzoom_fallback_policy {
            SurfaceUnzoomFallbackPolicy::Builtin => {
                solved.surface_unzoom_fallback_rect(24.0, 24.0, 3.0)
            }
            SurfaceUnzoomFallbackPolicy::HostManaged => None,
        };
        solved.set_surface_unzoom_fallback_bounds(fallback_bounds);
        // The core projects title bars into padded_bounds without changing committed
        // coordinates. A transient host resize must not overwrite the rebase reference.
        Some(std::rc::Rc::new(solved))
    }

    pub(super) fn prepare_surface(
        &mut self,
        solved: &std::rc::Rc<SurfaceLayout>,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> BTreeMap<NodeId, TabBar> {
        if dockspace_host::timing::FrameDemand::from_frame(&self.dockspace, solved).animate {
            ui.ctx().request_repaint();
        }
        let surface = solved.surface;
        self.sync_elevated_layers(solved, ui);
        if let Some(mount) = self.surface_mounts.get_mut(&surface) {
            mount.version = self.dockspace.version();
        }
        self.store_last_layout(surface, solved.clone());
        let previous_selection = self.last_tab_selections.remove(&surface);
        let mut next_selection = BTreeMap::new();
        self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
        let mut bars = BTreeMap::new();
        for tabs in solved.all_tabs() {
            if let Some(selected) = tabs.selected {
                next_selection.insert(tabs.node, selected);
            }
            let Some(header) = tabs.header_bounds else {
                continue;
            };
            if let Some(selected) = tabs.selected
                && let Some(prev_map) = &previous_selection
                && prev_map.get(&tabs.node) != Some(&selected)
            {
                // A center drop, dock back, or close may select a different tab without an
                // explicit selection command. Reveal it before preparing the new tab strip.
                self.pending_tab_reveals
                    .entry((surface, tabs.node))
                    .or_insert(selected);
            }
            let drawer = drawer_for_tabs(solved, tabs);
            let bar = self.prepare_tab_bar(surface, tabs, header, drawer, ui, style, viewer);
            if bar.strip.viewport.width() > 0.0
                && self
                    .pending_tab_reveals
                    .get(&(surface, tabs.node))
                    .is_some_and(|key| {
                        tabs.members
                            .iter()
                            .any(|member| member.key == *key && member.visible)
                    })
            {
                self.pending_tab_reveals.remove(&(surface, tabs.node));
            }
            self.tab_scroll_offsets
                .insert(tabs.node, bar.strip.scroll_offset);
            self.last_tab_strips
                .insert((surface, tabs.node), bar.strip.clone());
            bars.insert(tabs.node, bar);
        }
        self.last_tab_selections.insert(surface, next_selection);
        if let Some(menu) = &mut self.overflow_menu
            && menu.surface == surface
        {
            if let Some(anchor) = bars
                .get(&menu.tabs_node)
                .and_then(|bar| bar.strip.overflow_menu)
            {
                menu.anchor = anchor;
            } else {
                self.dismiss_overflow_menu(ui.ctx());
            }
        }
        self.used_tab_suffixes
            .retain(|&(sid, node), _| sid != surface || bars.contains_key(&node));
        self.revealed_closes
            .retain(|&(sid, node), _| sid != surface || bars.contains_key(&node));
        {
            let chrome = self.chrome_states.entry(surface).or_default();
            chrome.prune_nodes(|node| self.dockspace.has_tabs(node));
            chrome.retain_presented_strips(|node| bars.contains_key(&node));
            for (&node, bar) in &bars {
                chrome.set_strip(surface, node, bar.strip.clone());
            }
        }
        bars
    }

    pub(super) fn dock_point(
        &self,
        surface: SurfaceId,
        pos: Pos2,
        ctx: &Context,
    ) -> Option<LogicalPoint> {
        let mount = self.surface_mounts.get(&surface)?;
        if !mount.clip.contains(pos) || self.popup_covers(surface, pos) {
            return None;
        }
        let current_viewport = mount
            .viewport
            .is_none_or(|viewport| viewport == ctx.viewport_id());
        if !mount.allows_interaction
            || (current_viewport && !ctx.memory(|memory| memory.allows_interaction(mount.layer)))
            || (current_viewport
                && ctx.layer_id_at(pos).is_some_and(|layer| {
                    layer != mount.layer
                        && !self
                            .elevated_layers
                            .get(&surface)
                            .is_some_and(|layers| layers.ids.contains(&layer))
                }))
        {
            return None;
        }
        Some(to_local_point(pos, mount.rect))
    }

    fn presented_press(
        &self,
        surface: SurfaceId,
        pos: Pos2,
        avail: Rect,
        ui: &Ui,
        metrics_changed: bool,
    ) -> Option<PresentedPress> {
        let layout = self.last_layouts.get(&surface)?;
        let mount = self.surface_mounts.get(&surface)?;
        if (!layout.motion_active && !metrics_changed)
            || layout.direction != self.direction
            || mount.rect != avail
            || mount.clip != avail.intersect(ui.clip_rect())
        {
            return None;
        }
        // Resolve the receiver from the last presentation before advancing the spring.
        let Some(point) = self.dock_point(surface, pos, ui.ctx()) else {
            return Some(PresentedPress::default());
        };
        let floating = self.visible_float_at(layout, point);
        let mut press = PresentedPress {
            accessible: true,
            owner: interaction_owner(layout, point),
            floating: floating.map(|frame| frame.id),
            focus: self.focus_target_at(layout, point),
            ..Default::default()
        };
        let tabs = self.hit_tree(layout, point).and_then(|tree| {
            tree.tabs.iter().rev().find(|tabs| {
                tabs.header_bounds
                    .is_some_and(|header| header.contains(point))
            })
        });
        if let Some(tabs) = tabs
            && let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node))
            && !self
                .used_tab_suffixes
                .get(&(surface, tabs.node))
                .is_some_and(|bounds| bounds.contains(point))
        {
            let owner_clip = layout.visible_header_bounds(tabs.node)?;
            let hit = tab_header_clip(strip, avail, mount.clip)
                .and_then(|clip| clip.intersect(owner_clip))
                .and_then(|clip| strip.hit_test_clipped(point, clip));
            press.tab_hit = hit.map(|hit| (tabs.node, hit));
        }
        Some(press)
    }

    pub(super) fn mark_item_rendered(&mut self, ctx: &Context, item: ItemId) -> bool {
        if self.render_context.as_ref() != Some(ctx) {
            self.render_context = Some(ctx.clone());
            self.render_passes.clear();
        }
        let pass = self.render_passes.entry(ctx.viewport_id()).or_default();
        let number = ctx.cumulative_pass_nr();
        if pass.number != number {
            pass.number = number;
            pass.rendered_items.clear();
        }
        pass.rendered_items.insert(item)
    }

    pub(super) fn clear_layer_paint(ctx: &Context, layer: LayerId) {
        ctx.graphics_mut(|graphics| {
            if let Some(list) = graphics.get_mut(layer) {
                *list = egui::layers::PaintList::default();
            }
        });
    }

    pub(super) fn clear_area(ctx: &Context, layer: LayerId) {
        ctx.memory_mut(|mem| {
            mem.areas_mut().set_state(
                layer,
                egui::AreaState {
                    interactable: false,
                    ..Default::default()
                },
            );
        });
    }
}

// The outer half of an island resize grip extends beyond its opaque card.
fn interaction_owner(layout: &SurfaceLayout, point: LogicalPoint) -> Option<SurfaceHitOwner> {
    let owner = layout.topmost_hit_owner(point);
    if let Some(dockspace::SurfaceResizeHit::EdgeDock(side)) = layout.resize_target_at(point)
        && let Some(dock) = layout
            .edge_docks
            .iter()
            .find(|d| d.side == side && d.is_island())
    {
        return Some(dock.owner());
    }
    owner
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{DockLayout, DockNode, DockPolicy, MAIN_SURFACE};

    struct Viewer;
    impl PaneViewer for Viewer {
        fn title(&mut self, _: ItemId) -> egui::WidgetText {
            "Test".into()
        }
        fn ui(&mut self, _: &mut Ui, _: ItemId) {}
    }

    #[test]
    fn retired_surface_cannot_recreate_buffers_on_resolve_or_recycle() {
        let mut ws = EguiDockWorkspace::new(
            DockLayout::single(DockNode::pane(ItemId::const_new::<1>())),
            DockPolicy::default(),
        )
        .unwrap();
        let dead = SurfaceId::const_new::<2>();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let style = EguiDockStyle::default();
        let frame = ws
            .solve_layout(MAIN_SURFACE, rect, Duration::ZERO, &style, &Viewer)
            .unwrap();
        ws.last_layouts.insert(dead, frame);
        assert!(
            ws.solve_layout(dead, rect, Duration::ZERO, &style, &Viewer)
                .is_none()
        );
        assert!(!ws.solve_buffers.contains_key(&dead));
        assert!(!ws.last_layouts.contains_key(&dead));
    }

    #[test]
    fn presentation_cleanup_preserves_an_occupied_spare_layout() {
        let mut ws = EguiDockWorkspace::new(
            DockLayout::single(DockNode::pane(ItemId::const_new::<1>())),
            DockPolicy::default(),
        )
        .unwrap();
        let mut solve = |side| {
            ws.solve_layout(
                MAIN_SURFACE,
                Rect::from_min_size(Pos2::ZERO, Vec2::splat(side)),
                Duration::ZERO,
                &EguiDockStyle::default(),
                &Viewer,
            )
            .unwrap()
        };
        let visible = solve(100.0);
        let spare = solve(200.0);
        ws.last_layouts.insert(MAIN_SURFACE, visible);
        ws.recycle_layout_rc(MAIN_SURFACE, spare);
        ws.clear_surface_presentation(MAIN_SURFACE);
        assert_eq!(
            ws.solve_buffers[&MAIN_SURFACE]
                .layout()
                .unwrap()
                .bounds
                .width(),
            200.0
        );
        assert!(ws.last_layouts.is_empty());
    }
}
