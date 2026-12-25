//! Contained floating frames and their layer stack.

use super::EguiDockWorkspace;
use super::focus::allows_workspace_interaction;
use super::gestures::{Gesture, pointer_press, resize_drag_points};
use super::menus::TabContextMenuState;
use super::paint::{
    ACTION_BUTTON_WIDTH, ActionIcon, action_button, paint_floating_shadow,
    press_or_keyboard_button, to_egui_rect, to_local_point, top_corners,
};
use super::paint::{label_anchor, paint_slot};
use super::surface::{PresentedPress, ViewerMetrics};
use super::tab_bar::TabBar;
use crate::multiview::invalidate_monitor_cache;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    CloseScope, DockSide, DragSource, FloatingId, FloatingTitleTarget, LogicalPoint, NodeId,
    ResizeEdge, SolvedFloating, SurfaceId, SurfaceLayout, TabKey,
};
use dockspace_chrome::{ContentSlotSpec, HeaderActionId, HeaderActionSlot, SolvedHeader};
use egui::{
    Align2, Context, CursorIcon, FontId, LayerId, Order, PointerButton, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};
use std::collections::BTreeMap;

// Both area memory and paint lists belong to the viewport that registered them.
pub(super) struct ElevatedLayers {
    ctx: Context,
    viewport: egui::ViewportId,
    pub(super) ids: Vec<LayerId>,
}

impl ElevatedLayers {
    fn clear(&self) {
        for &layer in &self.ids {
            EguiDockWorkspace::clear_layer_paint(&self.ctx, layer);
            EguiDockWorkspace::clear_area(&self.ctx, layer);
        }
    }
}

impl EguiDockWorkspace {
    pub(super) fn floating_layer(
        &self,
        surface: SurfaceId,
        rank: usize,
        parent: LayerId,
    ) -> LayerId {
        // Layers stay in stack order while widget IDs follow the float when its rank changes.
        let order = parent.order.max(Order::Middle);
        LayerId::new(order, self.widget_id(("float_layer", surface, rank, order)))
    }

    pub(super) fn clear_elevated_layers(&mut self, surface: SurfaceId, ctx: &Context) {
        self.retire_elevated_layers(surface);
        self.flush_stale_elevated_layers(ctx);
    }

    pub(super) fn retire_elevated_layers(&mut self, surface: SurfaceId) {
        if let Some(layers) = self.elevated_layers.remove(&surface) {
            self.retire_layer_stack(layers);
        }
    }

    pub(super) fn retire_layer_stack(&mut self, layers: ElevatedLayers) {
        if layers.ctx.viewport_id() == layers.viewport {
            layers.clear();
        } else {
            self.stale_elevated_layers.push(layers);
        }
    }

    pub(super) fn flush_stale_elevated_layers(&mut self, ctx: &Context) {
        if self.stale_elevated_layers.is_empty() {
            return;
        }
        let viewport = ctx.viewport_id();
        self.stale_elevated_layers.retain(|layers| {
            if layers.ctx != *ctx {
                return true;
            }
            if layers.viewport != viewport {
                // egui drops area memory when a native viewport disappears.
                return ctx.input(|i| i.raw.viewports.contains_key(&layers.viewport));
            }
            layers.clear();
            false
        });
    }

    pub(super) fn is_dragged_float(&self, id: FloatingId) -> bool {
        self.dockspace.active_drag_source() == Some(DragSource::Floating(id))
    }

    pub(super) fn visible_float_at<'layout>(
        &self,
        layout: &'layout SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<&'layout SolvedFloating> {
        layout
            .layers()
            .rev()
            .filter_map(|layer| layer.floating)
            .find(|frame| !self.is_dragged_float(frame.id) && frame.clip_bounds.contains(point))
    }

    pub(super) fn island_layer(
        &self,
        surface: SurfaceId,
        side: DockSide,
        parent: LayerId,
    ) -> LayerId {
        let order = parent.order.max(Order::Middle);
        LayerId::new(
            order,
            self.widget_id(("island_layer", surface, side, order)),
        )
    }

    pub(super) fn sync_elevated_layers(&mut self, solved: &SurfaceLayout, ui: &Ui) {
        let surface = solved.surface;
        let mount = self.surface_mounts[&surface];
        let ctx = ui.ctx();
        let viewport = ctx.viewport_id();
        if self
            .elevated_layers
            .get(&surface)
            .is_some_and(|old| old.ctx != *ctx || old.viewport != viewport)
        {
            self.retire_elevated_layers(surface);
        }
        let mut layers = Vec::new();
        let mut register = |layer: LayerId, rect: Rect, enabled: bool| {
            let rect = rect.intersect(mount.clip);
            ui.ctx().memory_mut(|mem| {
                mem.areas_mut().set_state(
                    layer,
                    egui::AreaState {
                        pivot_pos: Some(rect.min),
                        size: Some(rect.size().max(Vec2::ZERO)),
                        interactable: rect.is_positive() && enabled,
                        ..Default::default()
                    },
                );
            });
            if mount.layer.order == layer.order {
                ui.ctx().set_sublayer(mount.layer, layer);
            }
            layers.push(layer);
        };
        // egui preserves insertion order within an Order. Reserve all four ranks before
        // the first float, even if an island is enabled later in the session.
        if !solved.contained.is_empty()
            || solved
                .edge_docks
                .iter()
                .any(dockspace::SolvedEdgeDock::is_island)
        {
            for side in [
                DockSide::Left,
                DockSide::Right,
                DockSide::Top,
                DockSide::Bottom,
            ] {
                let layer = self.island_layer(surface, side, mount.layer);
                let dock = solved.edge_docks.iter().find(|d| {
                    d.side == side
                        && d.is_island()
                        && (d.open || d.collapsed_strip_bounds.is_some())
                });
                let rect = dock.map_or(Rect::ZERO, |d| {
                    let bounds = to_egui_rect(d.bounds, mount.rect);
                    d.resize_handle
                        .filter(|_| d.open && !d.auto_collapsed)
                        .map_or(bounds, |handle| {
                            bounds.union(to_egui_rect(handle, mount.rect))
                        })
                });
                register(layer, rect, dock.is_some());
            }
        }
        for (rank, floating) in solved.contained.iter().enumerate() {
            let layer = self.floating_layer(surface, rank, mount.layer);
            register(
                layer,
                to_egui_rect(floating.clip_bounds, mount.rect),
                !self.is_dragged_float(floating.id),
            );
        }
        if let Some(previous) = self.elevated_layers.get(&surface) {
            for &layer in previous.ids.iter().filter(|l| !layers.contains(l)) {
                Self::clear_layer_paint(ctx, layer);
                Self::clear_area(ui.ctx(), layer);
            }
        }
        if layers.is_empty() {
            self.elevated_layers.remove(&surface);
        } else {
            self.elevated_layers.insert(
                surface,
                ElevatedLayers {
                    ctx: ctx.clone(),
                    viewport,
                    ids: layers,
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn render_floating(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        fl: &SolvedFloating,
        rank: usize,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        let outer = to_egui_rect(fl.outer_bounds, avail);
        let clip = to_egui_rect(fl.clip_bounds, avail).intersect(ui.clip_rect());
        let layer_id = self.floating_layer(surface, rank, ui.layer_id());
        let mut fl_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(self.widget_id(("float_chrome", surface, fl.id)))
                .layer_id(layer_id)
                .max_rect(outer),
        );
        let shadow_painter = ui.painter_at(ui.clip_rect()).with_layer_id(layer_id);
        fl_ui.set_clip_rect(clip);
        let title_rect = to_egui_rect(fl.title_bounds, avail);
        let title = fl
            .title
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                fl.tree
                    .panes
                    .first()
                    .map(|pane| viewer.title(pane.item).text().to_owned())
                    .filter(|title| !title.is_empty())
            })
            .unwrap_or_else(|| {
                style
                    .labels
                    .floating_title
                    .replace("{id}", &fl.id.get().to_string())
            });

        let source = DragSource::Floating(fl.id);
        let can_dock_back = self
            .dockspace
            .can_dock_floating_back(surface, fl.id)
            .is_ok();
        let can_pop_out = self.can_pop_out_from(surface, source);
        let can_close = self.can_close_scope(CloseScope::Root(fl.root), viewer);
        let title_target = fl.title_target().and_then(|target| match target {
            FloatingTitleTarget::Tab { tabs, key } => Some((tabs, key)),
            FloatingTitleTarget::Pane(item) => self
                .dockspace
                .item_location(item)
                .map(|p| (p.node, TabKey::Item(item))),
        });
        let menu_target = title_target.or_else(|| {
            fl.tree
                .tabs
                .iter()
                .find_map(|tabs| tabs.selected.map(|key| (tabs.node, key)))
                .or_else(|| {
                    fl.tree
                        .panes
                        .first()
                        .map(|pane| (pane.node, TabKey::Item(pane.item)))
                })
        });
        let header = fl.visible_title_bounds().and_then(|bounds| {
            let visible = to_egui_rect(bounds, avail).intersect(clip);
            if !visible.is_positive() {
                return None;
            }
            let bounds = dockspace::LogicalRect::from_min_max(
                to_local_point(visible.min, avail),
                to_local_point(visible.max, avail),
            )
            .ok()?;
            let grip = 24.0_f64.min(bounds.width() * 0.5);
            let width = f64::from(ACTION_BUTTON_WIDTH);
            let actions = [
                HeaderActionSlot::new(
                    HeaderActionId::DockBack,
                    if can_dock_back { width } else { 0.0 },
                    2,
                ),
                HeaderActionSlot::new(
                    HeaderActionId::PopOut,
                    if can_pop_out { width } else { 0.0 },
                    1,
                ),
                HeaderActionSlot::new(
                    HeaderActionId::PaneMenu,
                    if menu_target.is_some() {
                        width.min(bounds.width() - grip)
                    } else {
                        0.0
                    },
                    4,
                ),
                HeaderActionSlot::new(
                    HeaderActionId::Close,
                    if can_close { width } else { 0.0 },
                    3,
                ),
            ];
            Some(SolvedHeader::solve(
                bounds,
                self.direction,
                0.0,
                grip,
                &[],
                &actions,
            ))
        });
        let drag_rect = header
            .as_ref()
            .map_or(Rect::NOTHING, |h| to_egui_rect(h.content_bounds, avail));
        let floating_id = self.widget_id(("float", surface, fl.id));
        if drag_rect.is_positive()
            && !occluded
            && allows_workspace_interaction(&fl_ui)
            && !self.gesture.blocks_widgets()
        {
            if let Some((node, key)) = menu_target
                && let Some(pos) = pointer_press(ui.ctx(), PointerButton::Secondary)
                && drag_rect.contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(layer_id)
            {
                let menu =
                    TabContextMenuState::floating(surface, fl.id, node, key, pos, Align2::LEFT_TOP);
                self.open_context_menu(menu, ui.ctx());
            }
            let drag_resp = fl_ui
                .interact(
                    drag_rect,
                    floating_id.with("title"),
                    Sense::CLICK | Sense::DRAG,
                )
                .on_hover_cursor(CursorIcon::Grab);
            if let Some((start_local, cur_local)) = resize_drag_points(&drag_resp, avail) {
                let alt = ui.ctx().input(|i| i.modifiers.alt);
                if alt && self.dockspace.can_drag(source).is_ok() {
                    let (grab_offset, size) = self.drag_geometry_for_source(
                        surface,
                        DragSource::Floating(fl.id),
                        start_local,
                    );
                    if let Ok(source_surface) = self.dockspace.begin_drag(
                        DragSource::Floating(fl.id),
                        grab_offset,
                        Some(size),
                    ) {
                        self.gesture = Gesture::Drag {
                            surface: source_surface,
                            title: title.clone(),
                            last_status: None,
                        };
                        invalidate_monitor_cache();
                        self.drain_core_outputs();
                        Self::clear_area(ui.ctx(), layer_id);
                        ui.ctx().request_repaint();
                        return;
                    }
                } else if self
                    .dockspace
                    .begin_floating_move(surface, fl.id, start_local)
                    .is_ok()
                {
                    let metrics = ViewerMetrics {
                        viewer,
                        metrics: &style.metrics,
                    };
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: Some(fl.id),
                        cursor: CursorIcon::Grabbing,
                        divider: None,
                    };
                }
                self.drain_core_outputs();
            }
        }

        let float_painter = fl_ui.painter();
        paint_floating_shadow(
            &shadow_painter,
            outer,
            fl.is_frontmost,
            style.metrics.floating_radius,
            style,
        );
        float_painter.rect_filled(
            outer,
            crate::ResolvedMetrics::radius(style.metrics.floating_radius, outer, 0.0),
            style.theme.floating.bg,
        );
        let title_bg = if fl.is_frontmost {
            style.theme.floating.title_bg_frontmost
        } else {
            style.theme.floating.title_bg_inactive
        };
        float_painter.rect_filled(
            title_rect,
            top_corners(crate::ResolvedMetrics::radius(
                style.metrics.floating_radius,
                title_rect,
                title_rect.min.x - outer.min.x,
            )),
            title_bg,
        );
        if let Some(header) = &header {
            let chrome = self.chrome_states.entry(surface).or_default();
            for &action in &header.trailing_actions {
                chrome.register_floating_action(fl.id, action);
            }
            let dirty = title_target.is_some_and(|(_, key)| self.tab_is_dirty(key, viewer));
            let slots = header.content_slots(
                header.bounds,
                ContentSlotSpec::default()
                    .with_padding(10.0, 0.0)
                    .with_leading(if dirty { 7.0 } else { 0.0 }, 6.0),
            );
            if let Some((p, r)) = slots
                .leading
                .and_then(|s| paint_slot(fl_ui.painter(), s, avail))
            {
                p.circle_filled(r.center(), 3.2, style.theme.tabs.dirty_dot);
            }
            if let Some((p, r)) = paint_slot(fl_ui.painter(), slots.text, avail) {
                let (pos, align) = label_anchor(r, self.direction);
                p.text(
                    pos,
                    align,
                    &title,
                    FontId::proportional(13.0),
                    if fl.is_frontmost {
                        style.theme.floating.title_ink_frontmost
                    } else {
                        style.theme.floating.title_ink_inactive
                    },
                );
            }
        }

        let interactive =
            !occluded && allows_workspace_interaction(&fl_ui) && !self.gesture.blocks_widgets();
        let button = |id| {
            header
                .as_ref()?
                .action_bounds(id)
                .map(|r| to_egui_rect(r, avail))
        };
        if let Some(rect) = button(HeaderActionId::DockBack)
            && action_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::DockBack,
                style.labels.dock_back_tooltip.as_str(),
                interactive,
                style,
            )
        {
            let _ = self.dockspace.dock_floating_back(surface, fl.id, None);
            self.drain_core_outputs();
            return;
        }
        if let Some(rect) = button(HeaderActionId::PopOut)
            && action_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::PopOut,
                style.labels.pop_out_tooltip.as_str(),
                interactive,
                style,
            )
        {
            let _ = self.dockspace.pop_out(source, None, Some(title));
            self.drain_core_outputs();
            return;
        }
        if let Some(rect) = button(HeaderActionId::PaneMenu)
            && let Some((node, key)) = menu_target
            && press_or_keyboard_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::Ellipsis,
                style.labels.panel_actions.as_str(),
                interactive,
                None,
                style,
            )
        {
            self.toggle_panel_actions(surface, node, key, Some(fl.id), rect, ui.ctx());
        }
        if let Some(rect) = button(HeaderActionId::Close)
            && action_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::Close,
                style.labels.close_floating.as_str(),
                interactive,
                style,
            )
        {
            let _ = self.request_interactive_close(CloseScope::Root(fl.root), viewer);
            return;
        }

        // Render floating body tree + its internal splitters & 4-way junctions.
        fl_ui.set_clip_rect(clip);
        self.render_tree_chrome(
            surface,
            avail,
            &fl.tree,
            occluded,
            presented_press,
            &mut fl_ui,
            style,
            viewer,
            bars,
        );
        self.render_splitters_and_junctions_slice(
            surface,
            avail,
            Some(fl.id),
            &fl.tree.splitters,
            &fl.tree.junctions,
            occluded,
            &mut fl_ui,
            style,
            viewer,
        );

        // 8-way edge/corner resize slots.
        if !occluded && !self.gesture.blocks_widgets() {
            let resize_cursor = |edge: ResizeEdge| match edge {
                ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::ResizeVertical,
                ResizeEdge::Left | ResizeEdge::Right => CursorIcon::ResizeHorizontal,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::ResizeNwSe,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::ResizeNeSw,
            };
            for slot in &fl.resize_edges {
                if !slot.operable {
                    continue;
                }
                let r = to_egui_rect(slot.hit_bounds, avail);
                let resp = fl_ui.interact(
                    r,
                    self.widget_id(("float_edge", surface, fl.id, slot.edge)),
                    Sense::click_and_drag(),
                );
                // egui includes shared rectangle edges. Resolve the cursor and resize
                // from the same core slot regardless of which widget won the press.
                let drag = resize_drag_points(&resp, avail);
                let start = drag
                    .map(|(start, _)| start)
                    .or_else(|| resp.hover_pos().map(|pos| to_local_point(pos, avail)));
                let Some(edge) = start.and_then(|point| fl.resize_edge_at(point)) else {
                    continue;
                };
                let cursor = resize_cursor(edge);
                ui.ctx().set_cursor_icon(cursor);
                if let Some((start_local, cur_local)) = drag
                    && self
                        .dockspace
                        .begin_floating_resize(surface, fl.id, edge, start_local)
                        .is_ok()
                {
                    let metrics = ViewerMetrics {
                        viewer,
                        metrics: &style.metrics,
                    };
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: None,
                        cursor,
                        divider: None,
                    };
                    self.drain_core_outputs();
                    break;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_floating_contents(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        floating: &SolvedFloating,
        rank: usize,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let outer = to_egui_rect(floating.outer_bounds, avail);
        let clip = to_egui_rect(floating.clip_bounds, avail).intersect(ui.clip_rect());
        let mut content = ui.new_child(
            UiBuilder::new()
                .id_salt(self.widget_id(("float_content", surface, floating.id)))
                .layer_id(self.floating_layer(surface, rank, ui.layer_id()))
                .max_rect(outer),
        );
        let float_painter = content.painter_at(avail);
        content.set_clip_rect(clip);
        self.render_tree_contents(surface, avail, &floating.tree, &mut content, style, viewer);
        self.render_tree_borders(surface, avail, &floating.tree, true, &content, style);

        // Finish the floating layer after both its chrome and its pane contents.
        let title_rect = to_egui_rect(floating.title_bounds, avail);
        float_painter.line_segment(
            [title_rect.left_bottom(), title_rect.right_bottom()],
            Stroke::new(
                style.metrics.border_width,
                style.theme.floating.title_border,
            ),
        );
        let border = if floating.is_frontmost {
            style.theme.floating.border_frontmost
        } else {
            style.theme.floating.border_inactive
        };
        float_painter.rect_stroke(
            outer,
            crate::ResolvedMetrics::radius(style.metrics.floating_radius, outer, 0.0),
            Stroke::new(style.metrics.border_width, border),
            StrokeKind::Inside,
        );
    }

    pub(super) fn title_for_floating(
        &self,
        fid: FloatingId,
        viewer: &mut impl PaneViewer,
        style: &EguiDockStyle,
    ) -> String {
        for layout in self.last_layouts.values() {
            if let Some(fl) = layout.floating(fid) {
                if let Some(t) = fl.title.as_deref().filter(|t| !t.is_empty()) {
                    return t.to_owned();
                }
                if let Some(pane) = fl.tree.panes.first() {
                    let title = viewer.title(pane.item);
                    if !title.text().is_empty() {
                        return title.text().to_owned();
                    }
                }
            }
        }
        style
            .labels
            .floating_title
            .replace("{id}", &fid.get().to_string())
    }
}
