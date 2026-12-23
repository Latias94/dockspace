//! Docked tree chrome, pane contents, and split and edge dock controls.

use super::EguiDockWorkspace;
use super::focus::{allows_workspace_interaction, paint_keyboard_accent};
use super::gestures::{Gesture, resize_drag_points};
use super::paint::{
    ActionIcon, action_button, logical_bounds, paint_divider, paint_edge_strip,
    paint_floating_shadow, to_egui_rect, to_local_point,
};
use super::surface::{PresentedPress, ViewerMetrics};
use super::tab_bar::TabBar;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    Axis, DockSide, FloatingId, NodeId, SolvedEdgeDock, SolvedJunction, SolvedSplitter, SolvedTree,
    SplitterAdjustment, SurfaceId, SurfaceLayout,
};
use dockspace_chrome::{HeaderActionId, SolvedEdgeStrip, SolvedHeaderAction};
use dockspace_host::timing::{DEFAULT_HOVER_REVEAL_DELAY, HoverRevealTimer};
use egui::{
    Align2, Context, CornerRadius, CursorIcon, FontId, Id, Layout, PointerButton, Rect, Role,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Debug)]
pub(super) struct DividerHover {
    timer: HoverRevealTimer<Id>,
    pub(super) pass: u64,
}

impl Default for DividerHover {
    fn default() -> Self {
        Self {
            timer: HoverRevealTimer::new(DEFAULT_HOVER_REVEAL_DELAY),
            pass: 0,
        }
    }
}

impl EguiDockWorkspace {
    pub(super) fn container_style(
        &self,
        surface: SurfaceId,
        root: dockspace::RootId,
        style: &EguiDockStyle,
    ) -> (CornerRadius, egui::Color32, egui::Color32) {
        let metrics = &style.metrics;
        let colors = &style.theme.surfaces;
        let config = self.dockspace.config();
        let layout = self.last_layouts.get(&surface);
        if layout.is_some_and(|layout| {
            layout
                .edge_docks
                .iter()
                .any(|dock| dock.root == root && dock.is_island())
        }) {
            (
                metrics.island_radius,
                style.theme.drawers.island_bg,
                style.theme.drawers.island_border,
            )
        } else if config.pane_gap > config.splitter_thickness
            && self.dockspace.floating_id_for_root(surface, root).is_none()
        {
            (metrics.card_radius, colors.card, colors.border)
        } else {
            (metrics.container_radius, colors.pane, colors.border)
        }
    }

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
            let (radius, background, _) = self.container_style(surface, tabs.root, style);
            let fill = if is_empty_central {
                style.theme.surfaces.empty_central
            } else {
                background
            };
            if fill.a() != 0 {
                ui.painter().rect_filled(
                    outer,
                    crate::ResolvedMetrics::radius(radius, outer, 0.0),
                    fill,
                );
            }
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
            let background = style.theme.surfaces.empty_surface;
            if background.a() != 0 {
                ui.painter()
                    .rect_filled(empty_rect, CornerRadius::ZERO, background);
            }
            let mut child = ui.new_child(
                UiBuilder::new()
                    .ui_stack_info(crate::pane::hint(&style.labels.empty_surface, style))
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
                    .filter(|dock| !dock.is_island())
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
        if let Some(rect) = zoom_restore_rect(solved, avail) {
            ui.painter().rect(
                rect,
                CornerRadius::same(5),
                style.theme.drawers.mode_pill_bg,
                Stroke::new(
                    style.metrics.border_width,
                    style.theme.drawers.mode_pill_border,
                ),
                StrokeKind::Inside,
            );
            if action_button(
                ui,
                rect,
                self.widget_id(("zoom_restore", surface)),
                ActionIcon::Unzoom,
                &style.labels.restore_container,
                !self.gesture.blocks_widgets(),
                style,
            ) {
                let _ = self.dockspace.unzoom(surface);
                self.drain_core_outputs();
                ui.ctx().request_repaint();
            }
        }
        for dock in &solved.edge_docks {
            let mut island_ui;
            let drawer_ui = if dock.is_island() {
                island_ui = self.island_ui(surface, dock, avail, ui, "contents");
                if let Some(tree) = &dock.tree {
                    self.render_tree_contents(surface, avail, tree, &mut island_ui, style, viewer);
                    self.render_tree_borders(surface, avail, tree, false, &island_ui, style);
                }
                &mut island_ui
            } else {
                &mut *ui
            };
            if let Some(rect) = self.drawer_toggle_rect(surface, dock, avail) {
                if let Ok(bounds) = dockspace::LogicalRect::from_min_max(
                    to_local_point(rect.min, avail),
                    to_local_point(rect.max, avail),
                ) {
                    self.chrome_states
                        .entry(surface)
                        .or_default()
                        .register_edge_dock_action(
                            dock.root,
                            SolvedHeaderAction {
                                id: HeaderActionId::Pin,
                                bounds,
                            },
                        );
                }
                let is_island = self
                    .dockspace
                    .edge_dock_mode(surface, dock.side)
                    .unwrap_or(dock.mode)
                    == dockspace::EdgeDockMode::Island;
                let (icon, label) = ActionIcon::drawer_mode(is_island, &style.labels);
                drawer_ui.painter().rect(
                    rect,
                    CornerRadius::same(5),
                    style.theme.drawers.mode_pill_bg,
                    Stroke::new(
                        style.metrics.border_width,
                        style.theme.drawers.mode_pill_border,
                    ),
                    StrokeKind::Inside,
                );
                if action_button(
                    drawer_ui,
                    rect,
                    self.widget_id(("drawer_mode", surface, dock.side)),
                    icon,
                    label,
                    !self.gesture.blocks_widgets(),
                    style,
                ) {
                    let _ = self.dockspace.toggle_edge_dock_mode(surface, dock.side);
                    self.drain_core_outputs();
                    drawer_ui.ctx().request_repaint();
                }
            }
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
                            .ui_stack_info(crate::pane::hint(&style.labels.empty_central, style))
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
                let (radius, background, _) = self.container_style(surface, pane.root, style);
                ui.painter_at(clip_rect).rect_filled(
                    layout_rect,
                    crate::ResolvedMetrics::radius(radius, layout_rect, 0.0),
                    background,
                );
            }
            if self.provisional.as_ref().is_some_and(|prov| {
                prov.desired_visible() && self.preview.omit_source() == Some(pane.item)
            }) {
                ui.painter_at(clip_rect).text(
                    clip_rect.center(),
                    Align2::CENTER_CENTER,
                    style.labels.dragging_out.as_str(),
                    FontId::proportional(14.0),
                    style.theme.surfaces.empty_hint_ink,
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
                let occluded = self
                    .last_layouts
                    .get(&surface)
                    .is_some_and(|layout| !layout.is_pane_content_visible(pane.item));
                self.pending_focus_items.remove(&surface);
                if !occluded {
                    viewer.on_focus(&mut pane_ui, pane.item);
                }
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
        let paint_border = |painter: &egui::Painter, root, bounds, focused| {
            let rect = to_egui_rect(bounds, avail);
            let (radius, _, border) = self.container_style(surface, root, style);
            let radius = crate::ResolvedMetrics::radius(radius, rect, 0.0);
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(style.metrics.border_width, border),
                StrokeKind::Inside,
            );
            if focused {
                paint_keyboard_accent(
                    painter,
                    egui::epaint::RectShape::stroke(
                        rect,
                        radius,
                        Stroke::new(
                            style.metrics.focus_border_width,
                            if is_floating {
                                style.theme.surfaces.focus_ring
                            } else {
                                style.theme.surfaces.focused_border
                            },
                        ),
                        StrokeKind::Inside,
                    ),
                );
            }
        };
        for tabs in &tree.tabs {
            let show_outline = if tabs.header_bounds.is_none() {
                style.metrics.show_headerless_focus_border
            } else {
                style.metrics.show_docked_focus_border
            };
            let focused = tabs.selected.is_some()
                && show_outline
                && self.node_has_focus(surface, tabs.node, ui);
            paint_border(painter, tabs.root, tabs.bounds, focused);
        }
        for pane in tree.panes.iter().filter(|pane| pane.tabs_node.is_none()) {
            let clip = to_egui_rect(pane.clip_bounds, avail).intersect(ui.clip_rect());
            if clip.width() >= 1.0 && clip.height() >= 1.0 {
                let pane_painter = ui.painter_at(clip);
                paint_border(
                    &pane_painter,
                    pane.root,
                    pane.layout_bounds,
                    style.metrics.show_headerless_focus_border
                        && self.bare_pane_has_focus(surface, pane.node, ui),
                );
            }
        }
    }

    fn island_ui(
        &self,
        surface: SurfaceId,
        dock: &SolvedEdgeDock,
        avail: Rect,
        ui: &mut Ui,
        part: &'static str,
    ) -> Ui {
        let bounds = to_egui_rect(dock.bounds, avail);
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(self.widget_id(("island", part, surface, dock.root)))
                .layer_id(self.island_layer(surface, dock.side, ui.layer_id()))
                .max_rect(bounds),
        );
        child.set_clip_rect(bounds.intersect(ui.clip_rect()));
        child
    }

    // Closed strips and headerless trees have no panel menu. Keep a compact
    // mode button at the outer end, away from the inner resize boundary.
    fn collapsed_strip(&self, dock: &SolvedEdgeDock) -> Option<SolvedEdgeStrip> {
        let bounds = dock.collapsed_strip_bounds?;
        let extent = bounds.width().min(bounds.height()).min(26.0);
        Some(SolvedEdgeStrip::solve(
            bounds,
            dock.physical_side,
            self.direction,
            dock.allow_mode_change,
            extent,
            2.0,
        ))
    }

    pub(super) fn drawer_toggle_rect(
        &self,
        surface: SurfaceId,
        dock: &SolvedEdgeDock,
        avail: Rect,
    ) -> Option<Rect> {
        if !dock.open {
            let mode = to_egui_rect(self.collapsed_strip(dock)?.mode_bounds?, avail);
            return Some(Rect::from_center_size(
                mode.center(),
                Vec2::splat(mode.size().min_elem().min(20.0)),
            ));
        }
        if !dock.allow_mode_change
            || dock.tree.iter().flat_map(|tree| &tree.tabs).any(|tabs| {
                self.last_tab_strips
                    .get(&(surface, tabs.node))
                    .is_some_and(|strip| {
                        strip.action_bounds(HeaderActionId::Pin).is_some()
                            || strip.action_bounds(HeaderActionId::PaneMenu).is_some()
                    })
            })
        {
            return None;
        }
        let bounds = to_egui_rect(dock.bounds, avail);
        let size = bounds.size().min_elem().min(26.0);
        if size <= 0.0 {
            return None;
        }
        let inset = Vec2::splat(size * 0.5);
        let center = match dock.physical_side {
            DockSide::Left => bounds.left_bottom() + egui::vec2(inset.x, -inset.y),
            DockSide::Top if self.direction == dockspace::LayoutDirection::Rtl => {
                bounds.left_top() + inset
            }
            DockSide::Bottom if self.direction == dockspace::LayoutDirection::Rtl => {
                bounds.left_bottom() + egui::vec2(inset.x, -inset.y)
            }
            DockSide::Top => bounds.right_top() + egui::vec2(-inset.x, inset.y),
            _ => bounds.right_bottom() - inset,
        };
        Some(Rect::from_center_size(center, Vec2::splat(size.min(20.0))))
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
        let mut island_ui;
        let host_clip = ui.clip_rect().intersect(avail);
        let ui = if dock.is_island() && (dock.open || dock.collapsed_strip_bounds.is_some()) {
            island_ui = self.island_ui(surface, dock, avail, ui, "chrome");
            let outer = to_egui_rect(dock.bounds, avail);
            // Shadows extend beyond the content clip but stay inside the host.
            let painter = ui
                .ctx()
                .layer_painter(island_ui.layer_id())
                .with_clip_rect(host_clip);
            paint_floating_shadow(&painter, outer, true, style.metrics.island_radius, style);
            painter.rect(
                outer,
                crate::ResolvedMetrics::radius(style.metrics.island_radius, outer, 0.0),
                style.theme.drawers.island_bg,
                Stroke::new(
                    style.metrics.border_width,
                    style.theme.drawers.island_border,
                ),
                StrokeKind::Inside,
            );
            &mut island_ui
        } else {
            ui
        };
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
            if dock.is_island() {
                if let Some(tree) = &dock.tree {
                    self.render_splitters_and_junctions_slice(
                        surface,
                        avail,
                        None,
                        &tree.splitters,
                        &tree.junctions,
                        occluded,
                        ui,
                        style,
                        viewer,
                    );
                }
                ui.set_clip_rect(host_clip);
            }
            if !dock.auto_collapsed
                && let Some(handle_logical) = dock.resize_handle
            {
                let r = to_egui_rect(handle_logical, avail);
                let id = self.widget_id(("edge_resize", surface, dock.side, dock.mode));
                let axis = match dock.physical_side {
                    DockSide::Left | DockSide::Right => Axis::Horizontal,
                    DockSide::Top | DockSide::Bottom => Axis::Vertical,
                };
                let cursor = splitter_cursor(axis);
                let response = (!self.gesture.blocks_widgets() && allows_workspace_interaction(ui))
                    .then(|| ui.interact(r, id, Sense::click_and_drag()))
                    .filter(|_| !occluded);
                let highlight =
                    self.divider_highlight(surface, id, response.as_ref(), cursor, ui.ctx());
                let thickness = self.dockspace.config().splitter_thickness.max(0.0) as f32;
                let size = match axis {
                    Axis::Horizontal => Vec2::new(thickness.min(r.width()), r.height()),
                    Axis::Vertical => Vec2::new(r.width(), thickness.min(r.height())),
                };
                paint_divider(
                    ui.painter(),
                    Rect::from_center_size(r.center(), size),
                    axis,
                    highlight,
                    style,
                );
                // A locked workspace rejects resize updates, but the drawer can
                // still allow a drag to its outer edge to toggle it closed.
                if self.dockspace.policy().locked {
                    if dock.can_collapse()
                        && self.dockspace.policy().allow_resizing
                        && response
                            .as_ref()
                            .is_some_and(|r| r.drag_stopped_by(PointerButton::Primary))
                        && let Some(pos) = ui.input(|input| input.pointer.interact_pos())
                    {
                        let point = to_local_point(pos, avail);
                        let extent = match dock.physical_side {
                            DockSide::Left => point.x() - dock.bounds.x(),
                            DockSide::Right => dock.bounds.max().x() - point.x(),
                            DockSide::Top => point.y() - dock.bounds.y(),
                            DockSide::Bottom => dock.bounds.max().y() - point.y(),
                        };
                        if extent < self.dockspace.config().edge_dock_collapse_threshold
                            && extent < dock.bounds.axis_extent(axis)
                        {
                            let _ = self.dockspace.set_edge_dock_open(surface, dock.side, false);
                            self.drain_core_outputs();
                        }
                    }
                } else if let Some((start_local, cur_local)) = response
                    .as_ref()
                    .and_then(|resp| resize_drag_points(resp, avail))
                {
                    let metrics = ViewerMetrics {
                        viewer,
                        metrics: &style.metrics,
                    };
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
        } else if let Some(strip) = self.collapsed_strip(dock) {
            let r = to_egui_rect(strip.bounds, avail);
            let interactive = dock.can_expand() && !occluded && !self.gesture.blocks_widgets();
            let response = ui.interact(
                to_egui_rect(strip.expand_bounds, avail),
                self.widget_id(("edge_strip", surface, dock.side, dock.mode)),
                if interactive {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let hovered = interactive && response.hovered();
            let titles: Vec<_> = self
                .dockspace
                .items_in_root(dock.root)
                .into_iter()
                .filter(|&item| self.dockspace.is_item_open(item))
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
                    interactive,
                    style.labels.expand_drawer.as_str(),
                )
            });
            paint_edge_strip(&ui.painter_at(r), avail, strip, &titles, hovered, style);
            if hovered || (!occluded && dock.auto_collapsed && response.hovered()) {
                let tip = if dock.auto_collapsed {
                    style.labels.temporarily_collapsed.clone()
                } else if titles.is_empty() {
                    style.labels.expand_drawer.clone()
                } else {
                    format!("{}\n{}", style.labels.expand_drawer, titles.join("\n"))
                };
                if interactive {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let _ = response.clone().on_hover_text(tip);
            }
            if interactive && response.clicked() {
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
                    .filter(|d| !d.is_island())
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
                    .filter(|d| !d.is_island())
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
            let id = self.widget_id(("splitter", ui.layer_id(), floating_owner, splitter.id));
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
                let metrics = ViewerMetrics {
                    viewer,
                    metrics: &style.metrics,
                };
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
                let metrics = ViewerMetrics {
                    viewer,
                    metrics: &style.metrics,
                };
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
                            ui.layer_id(),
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
            let id = self.widget_id(("junction", ui.layer_id(), floating_owner, &junction.id));
            let response = (allows_interaction && !self.gesture.blocks_widgets())
                .then(|| ui.interact(r, id, Sense::click_and_drag()))
                .filter(|_| !occluded);
            if let Some(active) = self.divider_highlight(
                surface,
                id,
                response.as_ref(),
                CursorIcon::AllScroll,
                ui.ctx(),
            ) {
                let length = style.metrics.pill_length(active);
                let thickness = style.metrics.splitter_pill_thickness;
                for size in [Vec2::new(length, thickness), Vec2::new(thickness, length)] {
                    ui.painter().rect_filled(
                        Rect::from_center_size(r.center(), size),
                        CornerRadius::same(2),
                        if active {
                            style.theme.splitters.junction_active
                        } else {
                            style.theme.splitters.junction_hover
                        },
                    );
                }
            }
            if response
                .as_ref()
                .is_some_and(egui::Response::double_clicked)
            {
                let metrics = ViewerMetrics {
                    viewer,
                    metrics: &style.metrics,
                };
                let _ = self.dockspace.equalize_junction(
                    surface,
                    junction.id.clone(),
                    logical_bounds,
                    self.direction,
                    &metrics,
                );
                self.drain_core_outputs();
            } else if let Some((start_local, cur_local)) = response
                .as_ref()
                .and_then(|resp| resize_drag_points(resp, avail))
            {
                let metrics = ViewerMetrics {
                    viewer,
                    metrics: &style.metrics,
                };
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
    ) -> Option<bool> {
        if matches!(self.gesture, Gesture::Resize { surface: owner, divider: Some(active), .. } if owner == surface && active == id)
            || response.is_some_and(|response| response.dragged_by(PointerButton::Primary))
        {
            return Some(true);
        }
        if !response.is_some_and(egui::Response::hovered) {
            return None;
        }
        ctx.set_cursor_icon(cursor);
        let now = Duration::from_secs_f64(ctx.input(|input| input.time.max(0.0)));
        let pass = ctx.cumulative_pass_nr();
        let hover = self.divider_hovers.entry(surface).or_default();
        hover.pass = pass;
        let update = hover.timer.update(Some(id), now);
        if let Some(deadline) = update.next_deadline {
            ctx.request_repaint_after(deadline.saturating_sub(now));
        }
        update.revealed.map(|_| false)
    }
}

const fn splitter_cursor(axis: Axis) -> CursorIcon {
    match axis {
        Axis::Horizontal => CursorIcon::ResizeHorizontal,
        Axis::Vertical => CursorIcon::ResizeVertical,
    }
}

fn zoom_restore_rect(solved: &SurfaceLayout, avail: Rect) -> Option<Rect> {
    if solved.zoomed.is_none()
        || solved
            .main
            .as_ref()
            .is_some_and(|tree| tree.tabs.iter().any(|t| t.header_bounds.is_some()))
    {
        return None;
    }
    let bounds = to_egui_rect(solved.main_bounds, avail);
    let size = bounds.size().min_elem().min(26.0);
    if size <= 0.0 {
        return None;
    }
    let inset = Vec2::splat(size * 0.5);
    let center = match solved.direction {
        dockspace::LayoutDirection::Ltr => bounds.right_top() + egui::vec2(-inset.x, inset.y),
        dockspace::LayoutDirection::Rtl => bounds.left_top() + inset,
    };
    Some(Rect::from_center_size(center, Vec2::splat(size.min(20.0))))
}
