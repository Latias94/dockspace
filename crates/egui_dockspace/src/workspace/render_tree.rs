//! Docked tree chrome, pane contents, and split and edge dock controls.

use super::EguiDockWorkspace;
use super::focus::{allows_workspace_interaction, paint_keyboard_accent};
use super::gestures::{Gesture, resize_drag_points};
use super::paint::{logical_bounds, paint_divider, paint_edge_strip, to_egui_rect, to_local_point};
use super::surface::{PresentedPress, ViewerMetrics};
use super::tab_bar::TabBar;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    Axis, DockSide, FloatingId, NodeId, SolvedEdgeDock, SolvedJunction, SolvedSplitter, SolvedTree,
    SplitterAdjustment, SurfaceId, SurfaceLayout,
};
use egui::{
    Align2, Context, CornerRadius, CursorIcon, FontId, Id, Layout, PointerButton, Rect, Role,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use std::collections::BTreeMap;
use std::time::Duration;

const DIVIDER_HOVER_DELAY: Duration = Duration::from_millis(130);

#[derive(Clone, Copy)]
pub(super) struct DividerHover {
    id: Id,
    start: Duration,
    pub(super) pass: u64,
}

impl EguiDockWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tree_chrome(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        for tabs in &tree.tabs {
            let outer = to_egui_rect(tabs.bounds, avail);
            let is_empty_central = tabs.is_central && tabs.members.iter().all(|m| !m.visible);
            let fill = if is_empty_central {
                style.workspace_bg
            } else {
                style.pane_bg
            };
            ui.painter()
                .rect_filled(outer, style.container_corner_radius, fill);
            if let Some(header) = tabs.header_bounds
                && let Some(bar) = bars.get(&tabs.node)
            {
                self.render_tab_bar(
                    surface,
                    avail,
                    tabs,
                    header,
                    bar,
                    occluded,
                    presented_press,
                    ui,
                    style,
                    viewer,
                );
            }
        }
    }

    pub(super) fn render_surface_contents(
        &mut self,
        solved: &SurfaceLayout,
        avail: Rect,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let surface = solved.surface;
        if solved.main.is_none() {
            let empty_rect = to_egui_rect(solved.main_bounds, avail);
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.widget_id(("empty", surface)))
                    .max_rect(empty_rect),
            );
            child.set_clip_rect(empty_rect.intersect(ui.clip_rect()));
            viewer.empty_surface_ui(&mut child, surface);
        }
        let docked_trees = || {
            solved.main.iter().chain(
                solved
                    .edge_docks
                    .iter()
                    .filter_map(|dock| dock.tree.as_ref()),
            )
        };
        for tree in docked_trees() {
            self.render_tree_contents(surface, avail, tree, ui, style, viewer);
        }
        // Finish the outlines on the docked layer after all headers and pane contents.
        for tree in docked_trees() {
            self.render_tree_borders(surface, avail, tree, false, ui, style);
        }
        for (rank, floating) in solved.contained.iter().enumerate() {
            if !self.is_dragged_float(floating.id) {
                self.render_floating_contents(surface, avail, floating, rank, ui, style, viewer);
            }
        }
    }

    pub(super) fn render_tree_contents(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        for tabs in &tree.tabs {
            if tabs.is_central && tabs.members.iter().all(|m| !m.visible) {
                let content_rect = to_egui_rect(tabs.content_bounds, avail);
                let clip_rect = to_egui_rect(tabs.content_clip, avail).intersect(ui.clip_rect());
                if clip_rect.width() >= 1.0 && clip_rect.height() >= 1.0 {
                    let mut empty_ui = ui.new_child(
                        UiBuilder::new()
                            .id_salt(self.widget_id(("empty_central", surface, tabs.node)))
                            .max_rect(content_rect)
                            .layout(Layout::top_down(egui::Align::Min)),
                    );
                    empty_ui.set_clip_rect(clip_rect);
                    viewer.empty_central_ui(&mut empty_ui, surface, tabs.node);
                }
            }
        }

        for pane in &tree.panes {
            let layout_rect = to_egui_rect(pane.layout_bounds, avail);
            let clip_rect = to_egui_rect(pane.clip_bounds, avail).intersect(ui.clip_rect());
            if clip_rect.width() < 1.0 || clip_rect.height() < 1.0 {
                continue;
            }
            if pane.tabs_node.is_none() {
                ui.painter()
                    .rect_filled(layout_rect, style.container_corner_radius, style.pane_bg);
            }
            if self
                .provisional
                .as_ref()
                .is_some_and(|prov| prov.visible && prov.preview_item == Some(pane.item))
            {
                ui.painter_at(clip_rect).text(
                    clip_rect.center(),
                    Align2::CENTER_CENTER,
                    "Dragging out...",
                    FontId::proportional(14.0),
                    style.text_inactive,
                );
                continue;
            }
            if !self.mark_item_rendered(ui.ctx(), pane.item) {
                continue;
            }
            let mut pane_ui = ui.new_child(
                UiBuilder::new()
                    .scope_id(self.widget_id(("pane", viewer.id(pane.item))))
                    .max_rect(layout_rect)
                    .layout(Layout::top_down(egui::Align::Min)),
            );
            pane_ui.set_clip_rect(clip_rect);
            viewer.ui(&mut pane_ui, pane.item);
            if self.pending_focus_items.get(&surface) == Some(&pane.item)
                && allows_workspace_interaction(&pane_ui)
                && self.owns_keyboard(surface, ui.ctx())
            {
                self.pending_focus_items.remove(&surface);
                viewer.on_focus(&mut pane_ui, pane.item);
            }
        }
    }

    pub(super) fn render_tree_borders(
        &self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        is_floating: bool,
        ui: &Ui,
        style: &EguiDockStyle,
    ) {
        let painter = ui.painter();
        let paint_border = |bounds, focused| {
            let rect = to_egui_rect(bounds, avail);
            painter.rect_stroke(
                rect,
                style.container_corner_radius,
                style.border_stroke(),
                StrokeKind::Inside,
            );
            if focused {
                paint_keyboard_accent(
                    painter,
                    egui::epaint::RectShape::stroke(
                        rect,
                        style.container_corner_radius,
                        Stroke::new(style.border_width, style.focused_border_color),
                        StrokeKind::Inside,
                    ),
                );
            }
        };
        for tabs in &tree.tabs {
            let focused = !tabs.is_floating
                && tabs.selected.is_some()
                && (style.show_docked_focus_border || tabs.header_bounds.is_none())
                && self.node_has_focus(surface, tabs.node, ui);
            paint_border(tabs.bounds, focused);
        }
        for pane in tree.panes.iter().filter(|pane| pane.tabs_node.is_none()) {
            let clip = to_egui_rect(pane.clip_bounds, avail).intersect(ui.clip_rect());
            if clip.width() >= 1.0 && clip.height() >= 1.0 {
                paint_border(
                    pane.layout_bounds,
                    !is_floating && self.node_has_focus(surface, pane.node, ui),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_edge_dock(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        dock: &SolvedEdgeDock,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        if dock.open {
            if let Some(tree) = &dock.tree {
                self.render_tree_chrome(
                    surface,
                    avail,
                    tree,
                    occluded,
                    presented_press,
                    ui,
                    style,
                    viewer,
                    bars,
                );
            }
            if let Some(handle_logical) = dock.resize_handle {
                let r = to_egui_rect(handle_logical, avail);
                let id = self.widget_id(("edge_resize", surface, dock.side));
                let axis = match dock.physical_side {
                    DockSide::Left | DockSide::Right => Axis::Horizontal,
                    DockSide::Top | DockSide::Bottom => Axis::Vertical,
                };
                let cursor = splitter_cursor(axis);
                let response = (!occluded && !self.gesture.blocks_widgets())
                    .then(|| ui.interact(r, id, Sense::click_and_drag()));
                let highlight =
                    self.divider_highlight(surface, id, response.as_ref(), cursor, ui.ctx());
                paint_divider(ui.painter(), r, axis, highlight, style);
                if let Some((start_local, cur_local)) = response
                    .as_ref()
                    .and_then(|resp| resize_drag_points(resp, avail))
                {
                    let metrics = ViewerMetrics { viewer, style };
                    if self
                        .dockspace
                        .begin_edge_dock_resize(
                            surface,
                            dock.side,
                            start_local,
                            logical_bounds(avail),
                            self.direction,
                            &metrics,
                        )
                        .is_ok()
                    {
                        let _ = self.dockspace.update_resize(cur_local, &metrics);
                        self.gesture = Gesture::Resize {
                            surface,
                            moving: None,
                            cursor,
                            divider: Some(id),
                        };
                        self.drain_core_outputs();
                    }
                }
            }
        } else if let Some(strip_logical) = dock.collapsed_strip_bounds {
            let r = to_egui_rect(strip_logical, avail);
            let response = ui.interact(
                r,
                self.widget_id(("edge_strip", surface, dock.side)),
                Sense::click(),
            );
            let interactive = !occluded && !self.gesture.blocks_widgets();
            let hovered = interactive && response.hovered();
            let hidden = self.dockspace.to_layout().hidden_items;
            let titles: Vec<_> = self
                .dockspace
                .items_in_root(dock.root)
                .into_iter()
                .filter(|item| !hidden.contains(item))
                .filter_map(|item| {
                    let label = viewer
                        .title(item)
                        .text()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    (!label.is_empty()).then_some(label)
                })
                .collect();
            response.widget_info(|| {
                WidgetInfo::labeled(
                    Role::Button,
                    interactive && !dock.auto_collapsed,
                    "Expand drawer",
                )
            });
            paint_edge_strip(
                &ui.painter_at(r),
                r,
                dock.physical_side,
                &titles,
                hovered,
                style,
            );
            if hovered {
                let tip = if dock.auto_collapsed {
                    "Temporarily collapsed while window is narrow".to_owned()
                } else if titles.is_empty() {
                    "Expand drawer".to_owned()
                } else {
                    format!("Expand drawer\n{}", titles.join("\n"))
                };
                let _ = response
                    .clone()
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tip);
            }
            if interactive && !dock.auto_collapsed && response.clicked() {
                let _ = self.dockspace.toggle_edge_dock(surface, dock.side);
                self.drain_core_outputs();
            }
        }
    }

    pub(super) fn render_surface_splitters_and_junctions(
        &mut self,
        avail: Rect,
        solved: &SurfaceLayout,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) {
        let splitters: Vec<SolvedSplitter> = solved
            .main
            .iter()
            .flat_map(|t| t.splitters.iter().copied())
            .chain(
                solved
                    .edge_docks
                    .iter()
                    .filter_map(|d| d.tree.as_ref())
                    .flat_map(|t| t.splitters.iter().copied()),
            )
            .collect();
        let junctions: Vec<SolvedJunction> = solved
            .main
            .iter()
            .flat_map(|t| t.junctions.iter().cloned())
            .chain(
                solved
                    .edge_docks
                    .iter()
                    .filter_map(|d| d.tree.as_ref())
                    .flat_map(|t| t.junctions.iter().cloned()),
            )
            .collect();
        self.render_splitters_and_junctions_slice(
            solved.surface,
            avail,
            None,
            &splitters,
            &junctions,
            occluded,
            ui,
            style,
            viewer,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_splitters_and_junctions_slice(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        floating_owner: Option<FloatingId>,
        splitters: &[SolvedSplitter],
        junctions: &[SolvedJunction],
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) {
        let logical_bounds = logical_bounds(avail);

        let pointer = ui
            .ctx()
            .input(|input| input.pointer.interact_pos())
            .map(|pointer| to_local_point(pointer, avail));
        let pointer_over_junction = pointer.is_some_and(|point| {
            junctions
                .iter()
                .any(|j| j.operable && j.hit_bounds.contains(point))
        });
        let nearest_splitter = |point| {
            splitters
                .iter()
                .rev()
                .filter(|splitter| splitter.operable && splitter.hit_bounds.contains(point))
                .min_by(|left, right| {
                    left.draw_bounds
                        .distance_to_point(point)
                        .total_cmp(&right.draw_bounds.distance_to_point(point))
                })
        };
        // Expanded hitboxes can overlap when nested dividers nearly line up. egui gives the
        // last overlapping widget priority, so register the closest divider last.
        let nearest = pointer
            .filter(|_| !pointer_over_junction)
            .and_then(nearest_splitter);
        let nearest_id = nearest.map(|splitter| splitter.id);
        // egui hit-tests the previous frame. Keep widgets registered when the pointer is
        // elsewhere so a move and press in the same input batch can still hit a divider.
        let allows_interaction = allows_workspace_interaction(ui);
        for splitter in splitters
            .iter()
            .filter(|splitter| Some(splitter.id) != nearest_id)
            .chain(nearest)
        {
            let id = self.widget_id(("splitter", surface, floating_owner, splitter.id));
            let response =
                (allows_interaction && splitter.operable && !self.gesture.blocks_widgets())
                    .then(|| {
                        ui.interact(
                            to_egui_rect(splitter.hit_bounds, avail),
                            id,
                            Sense::click_and_drag(),
                        )
                    })
                    .filter(|_| !occluded);
            let cursor = splitter_cursor(splitter.axis);
            let highlight = self.divider_highlight(
                surface,
                id,
                response.as_ref().filter(|_| !pointer_over_junction),
                cursor,
                ui.ctx(),
            );
            paint_divider(
                ui.painter(),
                to_egui_rect(splitter.draw_bounds, avail),
                splitter.axis,
                highlight,
                style,
            );
            if response
                .as_ref()
                .is_some_and(egui::Response::double_clicked)
            {
                let target = pointer.and_then(nearest_splitter).unwrap_or(splitter);
                let metrics = ViewerMetrics { viewer, style };
                let _ = self.dockspace.adjust_splitter(
                    surface,
                    target.id,
                    SplitterAdjustment::Equalize { all: false },
                    logical_bounds,
                    self.direction,
                    &metrics,
                );
                self.drain_core_outputs();
            } else if let Some((start_local, cur_local)) = response
                .as_ref()
                .and_then(|resp| resize_drag_points(resp, avail))
            {
                let target = nearest_splitter(start_local).unwrap_or(splitter);
                let metrics = ViewerMetrics { viewer, style };
                if self
                    .dockspace
                    .begin_splitter_resize(
                        surface,
                        target.id,
                        start_local,
                        logical_bounds,
                        self.direction,
                        &metrics,
                    )
                    .is_ok()
                {
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: None,
                        cursor: splitter_cursor(target.axis),
                        divider: Some(self.widget_id((
                            "splitter",
                            surface,
                            floating_owner,
                            target.id,
                        ))),
                    };
                    self.drain_core_outputs();
                }
            }
        }

        // 2. Atomic 4-way Junctions register AFTER splitters so they take top hit priority.
        for junction in junctions {
            if !junction.operable {
                continue;
            }
            let r = to_egui_rect(junction.hit_bounds, avail);
            let id = self.widget_id(("junction", surface, floating_owner, &junction.id));
            let response = (allows_interaction && !self.gesture.blocks_widgets())
                .then(|| ui.interact(r, id, Sense::click_and_drag()))
                .filter(|_| !occluded);
            if let Some(length) = self.divider_highlight(
                surface,
                id,
                response.as_ref(),
                CursorIcon::AllScroll,
                ui.ctx(),
            ) {
                for size in [Vec2::new(length, 2.5), Vec2::new(2.5, length)] {
                    ui.painter().rect_filled(
                        Rect::from_center_size(r.center(), size),
                        CornerRadius::same(2),
                        style.splitter_hover,
                    );
                }
            }
            if response
                .as_ref()
                .is_some_and(egui::Response::double_clicked)
            {
                let metrics = ViewerMetrics { viewer, style };
                for &arm in &junction.id.arms {
                    let _ = self.dockspace.adjust_splitter(
                        surface,
                        arm,
                        SplitterAdjustment::Equalize { all: false },
                        logical_bounds,
                        self.direction,
                        &metrics,
                    );
                }
                self.drain_core_outputs();
            } else if let Some((start_local, cur_local)) = response
                .as_ref()
                .and_then(|resp| resize_drag_points(resp, avail))
            {
                let metrics = ViewerMetrics { viewer, style };
                if self
                    .dockspace
                    .begin_junction_resize(
                        surface,
                        junction.id.clone(),
                        start_local,
                        logical_bounds,
                        self.direction,
                        &metrics,
                    )
                    .is_ok()
                {
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: None,
                        cursor: CursorIcon::AllScroll,
                        divider: Some(id),
                    };
                    self.drain_core_outputs();
                }
            }
        }
    }

    fn divider_highlight(
        &mut self,
        surface: SurfaceId,
        id: Id,
        response: Option<&egui::Response>,
        cursor: CursorIcon,
        ctx: &Context,
    ) -> Option<f32> {
        if matches!(self.gesture, Gesture::Resize { surface: owner, divider: Some(active), .. } if owner == surface && active == id)
            || response.is_some_and(|response| response.dragged_by(PointerButton::Primary))
        {
            return Some(44.0);
        }
        if !response.is_some_and(egui::Response::hovered) {
            return None;
        }
        ctx.set_cursor_icon(cursor);
        let now = Duration::from_secs_f64(ctx.input(|input| input.time.max(0.0)));
        let pass = ctx.cumulative_pass_nr();
        let hover = self.divider_hovers.entry(surface).or_insert(DividerHover {
            id,
            start: now,
            pass,
        });
        if hover.id != id {
            *hover = DividerHover {
                id,
                start: now,
                pass,
            };
        }
        hover.pass = pass;
        let elapsed = now.saturating_sub(hover.start);
        if elapsed < DIVIDER_HOVER_DELAY {
            ctx.request_repaint_after(DIVIDER_HOVER_DELAY.saturating_sub(elapsed));
            None
        } else {
            Some(28.0)
        }
    }
}

const fn splitter_cursor(axis: Axis) -> CursorIcon {
    match axis {
        Axis::Horizontal => CursorIcon::ResizeHorizontal,
        Axis::Vertical => CursorIcon::ResizeVertical,
    }
}
