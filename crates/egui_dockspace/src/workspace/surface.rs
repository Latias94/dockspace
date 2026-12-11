//! Surface frame orchestration, layout solving, and presented hit testing.

use super::EguiDockWorkspace;
use super::focus::allows_workspace_interaction;
use super::gestures::{Gesture, PointerSample, any_pointer_press};
use super::paint::{ACTION_BUTTON_WIDTH, logical_bounds, to_egui_pos, to_local_point};
use super::tab_bar::{TabBar, collapsible_drawer};
#[cfg(feature = "native-multiview")]
use crate::multiview::NativeViewportHandles;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
#[cfg(feature = "motion")]
use dockspace::MotionFrame;
use dockspace::{
    ActiveResizeTarget, ChromeInsets, ContainerChromeKind, ContainerChromeQuery, DockSurface,
    FloatingChromeQuery, FloatingId, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics,
    LogicalPoint, LogicalRect, NodeId, PaneSizing, SurfaceId, SurfaceLayout,
};
use dockspace_chrome::TabStripHit;
use egui::{
    Context, CornerRadius, CursorIcon, LayerId, PointerButton, Pos2, Rect, Sense, Ui, Vec2,
    ViewportId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) struct SurfaceMount {
    pub(super) viewport: Option<ViewportId>,
    pub(super) rect: Rect,
    pub(super) clip: Rect,
    pub(super) layer: LayerId,
    pub(super) allows_interaction: bool,
    #[cfg(feature = "native-multiview")]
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
    pub(super) focus: Option<NodeId>,
    pub(super) tab_hit: Option<(NodeId, TabStripHit)>,
    pub(super) panel_menu: Option<NodeId>,
}

#[derive(Default)]
pub(super) struct ViewportPass {
    number: u64,
    rendered_items: BTreeSet<ItemId>,
}

pub(super) struct ViewerMetrics<'a, V: PaneViewer> {
    pub(super) viewer: &'a V,
    pub(super) style: &'a EguiDockStyle,
}

impl<V: PaneViewer> LayoutMetrics for ViewerMetrics<'_, V> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.viewer.sizing(item)
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, _config: &LayoutConfig) -> ChromeInsets {
        let header_height = if matches!(query.kind, ContainerChromeKind::TabsWithBar) {
            f64::from(self.style.tab_bar_height)
        } else {
            0.0
        };
        let b = f64::from(self.style.border_width);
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
        f64::from(self.style.floating_title_height)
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
        let style = self.resolve_style(ui.visuals());
        let avail = ui.available_rect_before_wrap();
        let interactive = allows_workspace_interaction(ui);
        let any_press = any_pointer_press(&ctx);
        let presented_press =
            any_press.and_then(|pos| self.presented_press(surface, pos, avail, ui));
        self.remember_surface_mount(surface, viewport, ui);
        if self
            .tab_press
            .as_ref()
            .is_some_and(|press| press.target.surface == surface)
            && (!interactive
                || ctx.input(|input| {
                    !input.focused
                        || input.viewport().focused == Some(false)
                        || input.pointer.button_pressed(PointerButton::Primary)
                }))
        {
            self.tab_press = None;
        }
        if self
            .middle_tab_press
            .is_some_and(|press| press.surface == surface)
            && ctx.input(|input| {
                !input.focused
                    || input.viewport().focused == Some(false)
                    || input.pointer.button_pressed(PointerButton::Middle)
                    || (!input.pointer.button_down(PointerButton::Middle)
                        && !input.pointer.button_clicked(PointerButton::Middle))
            })
        {
            self.middle_tab_press = None;
        }
        if let Some(mut drop) = self
            .pending_cross_viewport_drop
            .take_if(|drop| drop.surface == surface)
        {
            let valid = self
                .dock_point(surface, to_egui_pos(drop.point, avail), &ctx)
                .is_some();
            // All immediate children share the enclosing workspace pass. A child can run
            // more than one egui pass while the source is still on its original pass.
            let pass = if self.host_effects.is_none() && surface != self.dockspace.primary_surface()
            {
                ctx.cumulative_pass_nr_for(ctx.parent_viewport_id())
            } else {
                ctx.cumulative_pass_nr()
            };
            if valid && drop.first_target_pass.is_none_or(|first| first == pass) {
                drop.first_target_pass = Some(pass);
                self.pending_cross_viewport_drop = Some(drop);
                ctx.request_repaint();
            } else {
                self.finish_tab_drag(valid, &ctx);
                self.drain_core_outputs();
            }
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
        if avail.width() < 1.0 || avail.height() < 1.0 {
            return;
        }
        ui.allocate_rect(avail, Sense::hover());
        ui.painter()
            .rect_filled(avail, CornerRadius::ZERO, style.workspace_bg);

        let now = Duration::from_secs_f64(ctx.input(|i| i.time.max(0.0)));
        let Some(mut solved) = self.solve_layout(surface, avail, now, &style, viewer) else {
            return;
        };
        let mut tab_bars = self.prepare_surface(&solved, ui, &style, viewer);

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
        if observing_gesture && !interactive {
            self.cancel_active_gestures();
        } else if observing_gesture && self.pending_cross_viewport_drop.is_none() {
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
            if let Some(deadline) = self.dockspace.next_timer_deadline() {
                ctx.request_repaint_after(deadline.saturating_sub(now));
            }
        }
        if lifted || observing_gesture {
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                return;
            };
            if solved.all_tabs().eq(current.all_tabs()) {
                self.sync_floating_layers(&current, ui);
                self.last_layouts.insert(surface, current.clone());
            } else {
                tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            }
            solved = current;
        }

        let pointer_pos = PointerSample::read(&ctx).pos;
        self.update_focus(&solved, any_press, presented_press, ui);
        let shortcut_version = self.dockspace.version();
        self.handle_tab_shortcuts(&solved, any_press, ui, viewer);
        if self.dockspace.version() != shortcut_version {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_floating_layers(surface, &ctx);
                return;
            };
            tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            solved = current;
            self.update_focus(&solved, None, None, ui);
        }
        let interaction_pos = any_press
            .or_else(|| ctx.input(|input| input.pointer.press_origin()))
            .or(pointer_pos);
        let top_floating_at_pointer = presented_press.map_or_else(
            || {
                interaction_pos.and_then(|pos| {
                    let point = to_local_point(pos, avail);
                    self.visible_float_at(&solved, point).map(|fl| fl.id)
                })
            },
            |press| press.floating,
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
        if let Some(main_tree) = &solved.main {
            self.render_tree_chrome(
                surface,
                avail,
                main_tree,
                occluded || top_floating_at_pointer.is_some(),
                presented_press,
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        for dock in &solved.edge_docks {
            self.render_edge_dock(
                surface,
                avail,
                dock,
                occluded || top_floating_at_pointer.is_some(),
                presented_press,
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        self.render_surface_splitters_and_junctions(
            avail,
            &solved,
            occluded || top_floating_at_pointer.is_some(),
            ui,
            &style,
            viewer,
        );

        for (rank, fl) in solved.contained.iter().enumerate() {
            let blocked = occluded || top_floating_at_pointer.is_some_and(|top| top != fl.id);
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
            self.tab_press
                .take_if(|press| press.target.surface == surface);
        }
        self.render_overflow_menu(surface, avail, &solved, popup_wheel_y, ui, &style, viewer);
        self.render_context_menu(surface, &solved, popup_wheel_y, ui, &style, viewer);
        self.drain_core_outputs();
        if self.dockspace.version() != version
            || self.dockspace.is_resizing() != was_resizing
            || self.dockspace.active_drag_source().is_some() != was_dragging
        {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                for rank in 0..solved.contained.len() {
                    Self::clear_layer_paint(
                        &ctx,
                        self.floating_layer(surface, rank, ui.layer_id()),
                    );
                }
                self.clear_floating_layers(surface, &ctx);
                return;
            };
            let bars = self.prepare_surface(&current, ui, &style, viewer);
            let floats_changed = solved.contained != current.contained
                || self.dockspace.active_drag_source().is_some() != was_dragging;
            if floats_changed {
                // Keep floating chrome, z-order, and titlebar hit bounds synchronized with pane
                // bodies when a floating move/resize, unzoom, or menu action mutates `contained`.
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
            solved = current;
        }
        self.render_surface_contents(&solved, avail, ui, &style, viewer);
        match self.gesture {
            Gesture::Drag { .. } => ctx.set_cursor_icon(CursorIcon::Grabbing),
            Gesture::Resize { cursor, .. } => ctx.set_cursor_icon(cursor),
            _ => {}
        }
        if interactive && let Some(overlay) = &solved.overlay {
            self.render_overlay(&solved, avail, overlay, ui, &style);
        }
        if !ctx.input(|input| input.pointer.button_down(PointerButton::Middle)) {
            self.middle_tab_press
                .take_if(|press| press.surface == surface);
        }
        if self
            .divider_hovers
            .get(&surface)
            .is_some_and(|hover| hover.pass != ctx.cumulative_pass_nr())
        {
            self.divider_hovers.remove(&surface);
        }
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
                rect,
                clip: rect.intersect(ui.clip_rect()),
                layer: ui.layer_id(),
                allows_interaction: allows_workspace_interaction(ui),
                #[cfg(feature = "native-multiview")]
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
    }

    fn solve_layout(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) -> Option<SurfaceLayout> {
        let metrics = ViewerMetrics { viewer, style };
        let bounds = logical_bounds(avail);
        #[cfg(feature = "motion")]
        let solved = self.dockspace.solve_frame_animated(
            surface,
            bounds,
            self.direction,
            &metrics,
            Some(MotionFrame {
                now,
                settings: self.motion_settings,
                preference: self.motion_preference,
            }),
        );
        #[cfg(not(feature = "motion"))]
        let solved = {
            let _ = now;
            self.dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
        };
        let mut solved = solved.ok()?;
        if solved.zoomed.is_some()
            && solved.all_panes().next().is_none()
            && self.dockspace.unzoom(surface) == Ok(true)
        {
            // A persistent central tab group can outlive the last pane that was zoomed.
            solved = self
                .dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
                .ok()?;
        }
        if self.keep_floating_titlebars_reachable(&solved) {
            // Bounds changes from the host must agree with both the painted and hit-tested
            // float positions in this frame. Settle motion so the grab area is usable now.
            return self
                .dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
                .ok();
        }
        Some(solved)
    }

    fn keep_floating_titlebars_reachable(&mut self, layout: &SurfaceLayout) -> bool {
        let surface = layout.bounds;
        let moving = match self.dockspace.active_resize_target() {
            Some(ActiveResizeTarget::Floating { surface, floating })
                if surface == layout.surface =>
            {
                Some(floating)
            }
            _ => None,
        };
        let mut changed = false;
        for floating in &layout.contained {
            // The core owns bounds for a float under direct manipulation until release.
            if moving == Some(floating.id) {
                continue;
            }
            let title = floating.title_bounds;
            let outer = floating.outer_bounds;
            let left_inset = title.x() - outer.x();
            let top_inset = title.y() - outer.y();
            let grab_width = 44.0_f64.min(title.width()).min(surface.width());
            let min_x = surface.x() - left_inset - (title.width() - grab_width);
            let max_x = (surface.max().x() - left_inset - grab_width).max(min_x);
            let max_y = (surface.max().y() - top_inset - title.height()).max(surface.y());
            let x = outer.x().clamp(min_x, max_x);
            let y = outer.y().clamp(surface.y(), max_y);
            if ((x - outer.x()).abs() > 0.01 || (y - outer.y()).abs() > 0.01)
                && let Ok(bounds) = LogicalRect::new(x, y, outer.width(), outer.height())
            {
                changed |= self
                    .dockspace
                    .set_floating_bounds(layout.surface, floating.id, bounds)
                    .is_ok();
            }
        }
        changed
    }

    fn prepare_surface(
        &mut self,
        solved: &SurfaceLayout,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> BTreeMap<NodeId, TabBar> {
        #[cfg(feature = "motion")]
        if solved.motion_active {
            ui.ctx().request_repaint();
        }
        let surface = solved.surface;
        self.sync_floating_layers(solved, ui);
        let previous = self.last_layouts.insert(surface, solved.clone());
        let previous_selection: BTreeMap<_, _> = previous
            .iter()
            .flat_map(SurfaceLayout::all_tabs)
            .filter_map(|tabs| tabs.selected.map(|key| (tabs.node, key)))
            .collect();
        self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
        let mut bars = BTreeMap::new();
        for tabs in solved.all_tabs() {
            let Some(header) = tabs.header_bounds else {
                continue;
            };
            if let Some(selected) = tabs.selected
                && previous.is_some()
                && previous_selection.get(&tabs.node) != Some(&selected)
            {
                // A center drop, dock back, or close may select a different tab without an
                // explicit selection command. Reveal it before preparing the new tab strip.
                self.pending_tab_reveals
                    .entry((surface, tabs.node))
                    .or_insert(selected);
            }
            let collapsible = collapsible_drawer(solved, tabs);
            let bar = self.prepare_tab_bar(surface, tabs, header, collapsible, ui, style, viewer);
            if self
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
                            .floating_layers
                            .get(&surface)
                            .is_some_and(|layers| layers.contains(&layer))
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
    ) -> Option<PresentedPress> {
        let layout = self.last_layouts.get(&surface)?;
        let mount = self.surface_mounts.get(&surface)?;
        if !layout.motion_active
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
            floating: floating.map(|frame| frame.id),
            focus: self.focus_target_at(layout, point),
            ..Default::default()
        };
        let tabs = layout
            .all_tabs()
            .filter(|tabs| {
                let owner = layout
                    .contained
                    .iter()
                    .find(|frame| frame.root == tabs.root);
                owner.map(|frame| frame.id) == press.floating
                    && tabs
                        .header_bounds
                        .is_some_and(|header| header.contains(point))
            })
            .last();
        if let Some(tabs) = tabs
            && let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node))
            && !self
                .used_tab_suffixes
                .get(&(surface, tabs.node))
                .is_some_and(|bounds| bounds.contains(point))
        {
            press.tab_hit = strip.hit_test(point).map(|hit| (tabs.node, hit));
            // The panel menu is the final trailing action whenever the header has room.
            if let Some(header) = tabs.header_bounds
                && tabs.selected.is_some()
                && header.width() >= f64::from(ACTION_BUTTON_WIDTH)
                && match layout.direction {
                    LayoutDirection::Ltr => {
                        point.x() >= header.max().x() - f64::from(ACTION_BUTTON_WIDTH)
                    }
                    LayoutDirection::Rtl => {
                        point.x() <= header.x() + f64::from(ACTION_BUTTON_WIDTH)
                    }
                }
            {
                press.panel_menu = Some(tabs.node);
            }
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

    fn clear_layer_paint(ctx: &Context, layer: LayerId) {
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

pub(super) fn surface_roots(surface: &DockSurface) -> impl Iterator<Item = dockspace::RootId> + '_ {
    surface
        .main
        .iter()
        .chain(surface.edge_docks.iter().map(|dock| &dock.root))
        .chain(surface.floating.iter().map(|frame| &frame.root))
        .map(|root| root.id)
}
