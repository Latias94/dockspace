//! Contained floating frames and their layer stack.

use super::EguiDockWorkspace;
use super::focus::allows_workspace_interaction;
use super::gestures::{Gesture, pointer_press, resize_drag_points};
use super::menus::TabContextMenuState;
use super::paint::{
    ACTION_BUTTON_WIDTH, ActionIcon, action_button, paint_floating_shadow,
    press_or_keyboard_button, to_egui_rect, to_local_point, top_corners,
};
use super::surface::{PresentedPress, ViewerMetrics};
use super::tab_bar::TabBar;
use crate::multiview::invalidate_monitor_cache;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    CloseScope, DockSide, DragSource, FloatingId, LayoutDirection, LogicalPoint, NodeId,
    ResizeEdge, SolvedFloating, SurfaceId, SurfaceLayout, TabKey,
};
use egui::{
    Align2, Context, CursorIcon, FontId, LayerId, Order, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2,
};
use std::collections::BTreeMap;

impl EguiDockWorkspace {
    pub(super) fn floating_layer(
        &self,
        surface: SurfaceId,
        rank: usize,
        parent: LayerId,
    ) -> LayerId {
        // Layers stay in stack order while widget IDs follow the float when its rank changes.
        LayerId::new(
            parent.order.max(Order::Middle),
            self.widget_id(("float_layer", surface, rank)),
        )
    }

    pub(super) fn clear_elevated_layers(&mut self, surface: SurfaceId, ctx: &Context) {
        for layer in self.elevated_layers.remove(&surface).into_iter().flatten() {
            Self::clear_layer_paint(ctx, layer);
            Self::clear_area(ctx, layer);
        }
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
            .contained
            .iter()
            .rev()
            .find(|frame| !self.is_dragged_float(frame.id) && frame.clip_bounds.contains(point))
    }

    pub(super) fn island_layer(
        &self,
        surface: SurfaceId,
        side: DockSide,
        parent: LayerId,
    ) -> LayerId {
        LayerId::new(
            parent.order.max(Order::Middle),
            self.widget_id(("island_layer", surface, side)),
        )
    }

    pub(super) fn sync_elevated_layers(&mut self, solved: &SurfaceLayout, ui: &Ui) {
        let surface = solved.surface;
        let mount = self.surface_mounts[&surface];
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
            for &layer in previous.iter().filter(|l| !layers.contains(l)) {
                Self::clear_area(ui.ctx(), layer);
            }
        }
        self.elevated_layers.insert(surface, layers);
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
        let can_dock_back = self.dockspace.can_drag(source).is_ok();
        let can_pop_out = self.can_pop_out_from(surface, source);
        let can_close = self.can_close_scope(CloseScope::Root(fl.root), viewer);
        let title_target = match fl.tree.tabs.as_slice() {
            [tabs] if tabs.header_bounds.is_none() => tabs.selected.map(|key| (tabs.node, key)),
            [] => match fl.tree.panes.as_slice() {
                [pane] => Some((pane.node, TabKey::Item(pane.item))),
                _ => None,
            },
            _ => None,
        };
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
        let visible_title = title_rect.intersect(clip);
        let visible_width = if visible_title.is_positive() {
            visible_title.width()
        } else {
            0.0
        };
        let min_grip = 24.0_f32.min(visible_width * 0.5);
        let menu_width = if menu_target.is_some() && visible_width >= 28.0 {
            ACTION_BUTTON_WIDTH.min(visible_width - min_grip)
        } else {
            0.0
        };
        let mut inline = [can_dock_back, can_pop_out, can_close];
        let inline_width = |buttons: &[bool; 3]| {
            buttons.iter().filter(|&&enabled| enabled).count() as f32 * ACTION_BUTTON_WIDTH
        };
        if inline_width(&inline) + menu_width + min_grip > visible_width {
            inline.fill(false);
        }
        let buttons_w = inline_width(&inline) + menu_width;
        let drag_rect = match self.direction {
            LayoutDirection::Ltr => Rect::from_min_max(
                visible_title.min,
                Pos2::new(visible_title.max.x - buttons_w, visible_title.max.y),
            ),
            LayoutDirection::Rtl => Rect::from_min_max(
                Pos2::new(visible_title.min.x + buttons_w, visible_title.min.y),
                visible_title.max,
            ),
        };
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
                let mut menu = TabContextMenuState::new(surface, node, key, pos, Align2::LEFT_TOP);
                menu.floating_root = Some(fl.id);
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
                if alt && can_dock_back {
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

        let float_painter = fl_ui
            .painter()
            .with_clip_rect(avail.intersect(ui.clip_rect()));
        paint_floating_shadow(
            &float_painter,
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
                outer,
                title_rect.min.x - outer.min.x,
            )),
            title_bg,
        );
        if drag_rect.is_positive() {
            let title_painter = fl_ui.painter_at(drag_rect);
            let dirty = title_target.is_some_and(|(_, key)| self.tab_is_dirty(key, viewer));
            let (mut text_x, alignment, advance) = match self.direction {
                LayoutDirection::Ltr => (drag_rect.min.x + 10.0, Align2::LEFT_CENTER, 1.0),
                LayoutDirection::Rtl => (drag_rect.max.x - 10.0, Align2::RIGHT_CENTER, -1.0),
            };
            if dirty && drag_rect.width() >= 17.0 {
                title_painter.circle_filled(
                    Pos2::new(text_x + 3.0 * advance, drag_rect.center().y),
                    3.2,
                    style.theme.tabs.dirty_dot,
                );
                text_x += 13.0 * advance;
            }
            title_painter.text(
                Pos2::new(text_x, drag_rect.center().y),
                alignment,
                &title,
                FontId::proportional(13.0),
                if fl.is_frontmost {
                    style.theme.floating.title_ink_frontmost
                } else {
                    style.theme.floating.title_ink_inactive
                },
            );
        }

        let interactive =
            !occluded && allows_workspace_interaction(&fl_ui) && !self.gesture.blocks_widgets();
        let mut bx = match self.direction {
            LayoutDirection::Ltr => drag_rect.max.x,
            LayoutDirection::Rtl => drag_rect.min.x,
        };
        let direction = self.direction;
        let mut next_button_rect = |width| {
            let next = match direction {
                LayoutDirection::Ltr => bx + width,
                LayoutDirection::Rtl => bx - width,
            };
            let rect = Rect::from_min_max(
                Pos2::new(bx.min(next), visible_title.min.y),
                Pos2::new(bx.max(next), visible_title.max.y),
            );
            bx = next;
            rect
        };

        if inline[0]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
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
        if inline[1]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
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
        if menu_width > 0.0
            && let Some((node, key)) = menu_target
        {
            let rect = next_button_rect(menu_width);
            if press_or_keyboard_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::Ellipsis,
                style.labels.panel_actions.as_str(),
                interactive,
                None,
                style,
            ) {
                self.toggle_panel_actions(surface, node, key, Some(fl.id), rect, ui.ctx());
            }
        }
        if inline[2]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
                floating_id,
                ActionIcon::Close,
                style.labels.close_floating.as_str(),
                interactive,
                style,
            )
        {
            let _ = self.request_close(CloseScope::Root(fl.root), viewer);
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
                let cursor = match slot.edge {
                    ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::ResizeVertical,
                    ResizeEdge::Left | ResizeEdge::Right => CursorIcon::ResizeHorizontal,
                    ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::ResizeNwSe,
                    ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::ResizeNeSw,
                };
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(cursor);
                }
                if !self.gesture.blocks_widgets()
                    && resp.drag_started_by(PointerButton::Primary)
                    && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
                {
                    let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    let start_local = to_local_point(origin, avail);
                    let cur_local = to_local_point(pos, avail);
                    if self
                        .dockspace
                        .begin_floating_resize(surface, fl.id, slot.edge, start_local)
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
                    }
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
            if let Some(fl) = layout.contained.iter().find(|f| f.id == fid) {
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
