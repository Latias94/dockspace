//! Tab strip measurement, rendering, scrolling, and pointer interaction.

use super::EguiDockWorkspace;
use super::focus::{allows_workspace_interaction, paint_keyboard_accent};
use super::gestures::{Gesture, pointer_click, pointer_press};
use super::menus::TabContextMenuState;
use super::paint::{
    ACTION_BUTTON_WIDTH, ActionIcon, label_anchor, paint_action_icon, paint_slot,
    press_or_keyboard_button, to_egui_rect, to_local_point, top_corners,
};
use super::surface::PresentedPress;
use crate::pane::PaneViewer;
use crate::style::{
    EguiDockStyle, ResolvedMetrics, TabIndicatorPlacement, TabIndicatorScope, TabShape,
};
use dockspace::{
    DockSide, DragSource, LayoutDirection, LogicalRect, NodeId, SolvedEdgeDock, SolvedTabs,
    SurfaceId, SurfaceKind, SurfaceLayout, TabKey, ZoomTarget,
};
use dockspace_chrome::{
    HeaderActionId, HeaderActionSlot, MeasuredTabStrip, SolvedTabStrip, TabMeasurement,
    TabStripHit, TabStripRequest,
};
use dockspace_host::press::{Button, PointerSample, PressOutcome};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Layout, PointerButton, Pos2, Rect,
    Sense, Ui, UiBuilder, Vec2,
};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::time::Duration;

fn sample(pos: Pos2, time: f64) -> PointerSample {
    PointerSample {
        point: super::gestures::screen_point(pos),
        now: Duration::from_secs_f64(time.max(0.0)),
    }
}

const LAYOUT_ICON_WIDTH: f64 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TabClickTarget {
    pub(super) surface: SurfaceId,
    node: NodeId,
    key: Option<TabKey>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct TabPress {
    pub(super) target: TabClickTarget,
    reveal_offset: Option<f64>,
    repeated: bool,
}

struct DrawerActions {
    side: DockSide,
    physical_side: DockSide,
    island: bool,
    expanding: bool,
}

pub(super) struct TabBar {
    pub(super) strip: SolvedTabStrip,
    pub(super) measured: MeasuredTabStrip,
    labels: HashMap<TabKey, String>,
    drawer: Option<DrawerActions>,
    zoom: Option<ActionIcon>,
}

impl EguiDockWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_tab_bar(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        drawer: Option<&SolvedEdgeDock>,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> TabBar {
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let floating = self.dockspace.floating_id_for_root(surface, tabs.root);
        let source = tabs.selected.map(|key| tab_source(tabs.node, key));
        let zoom = self.zoom_action(surface, tabs, tabs.selected, viewer);
        let mut actions = Vec::with_capacity(7);
        let mut add = |id, priority| {
            actions.push(
                HeaderActionSlot::new(id, f64::from(ACTION_BUTTON_WIDTH), priority).normalized(),
            );
        };
        if drawer.is_some_and(SolvedEdgeDock::can_toggle) {
            add(HeaderActionId::CollapseDrawer, 90);
        }
        if drawer.is_some_and(|dock| dock.allow_mode_change) {
            add(HeaderActionId::Pin, 80);
        }
        if is_pop_out_surface && floating.is_none() && self.dockspace.can_dock_back(surface).is_ok()
        {
            add(HeaderActionId::DockBack, 70);
        }
        if style.metrics.show_inline_float_buttons
            && floating.is_none()
            && let Some(source) = source
        {
            if self.dockspace.can_float(source).is_ok() {
                add(HeaderActionId::Float, 20);
            }
            if self.can_pop_out_from(surface, source) {
                add(HeaderActionId::PopOut, 10);
            }
        }
        if zoom.is_some() {
            add(HeaderActionId::Zoom, 50);
        }
        if tabs.selected.is_some() {
            add(HeaderActionId::PaneMenu, u8::MAX);
        }

        let font_id = FontId::proportional(style.metrics.tab_font_size);
        let mut labels = HashMap::with_capacity(tabs.members.len());
        let scroll_offset = self
            .tab_scroll_offsets
            .get(&tabs.node)
            .copied()
            .unwrap_or(0.0);
        let measured: MeasuredTabStrip = TabStripRequest::new(header_logical, &tabs.members)
            .config(style.metrics.tab_strip)
            .trailing_actions(&actions)
            .measure(|m| {
                let text = match m.key {
                    TabKey::Item(id) => viewer.title(id).text().to_owned(),
                    TabKey::Layout(_) => m
                        .layout_title
                        .clone()
                        .unwrap_or_else(|| style.labels.layout.clone()),
                };
                let w = ui.fonts_mut(|f| {
                    f.layout_no_wrap(text.clone(), font_id.clone(), Color32::WHITE)
                        .size()
                        .x
                });
                labels.insert(m.key, text);
                let dirty = self.tab_is_dirty(m.key, viewer);
                let shared_slot = style.metrics.tab_strip.close_button_extent > 0.0;
                TabMeasurement::new(f64::from(w))
                    .with_leading(if m.pinned || matches!(m.key, TabKey::Layout(_)) {
                        LAYOUT_ICON_WIDTH
                    } else {
                        0.0
                    })
                    .with_closable(
                        !m.pinned
                            && !self.dockspace.policy().locked
                            && self.dockspace.can_close_tab(tabs.node, m.key)
                            && self
                                .dockspace
                                .all_in_scope(m.key.close_scope(), |item| viewer.closable(item))
                                .unwrap_or(false),
                    )
                    .with_status(if dirty && !shared_slot { 8.0 } else { 0.0 })
                    .with_reserve_trailing_slot(dirty && shared_slot)
            });
        let mut strip = measured
            .reproject(header_logical, scroll_offset, self.direction)
            .with_drop_target(surface, tabs.node);
        if strip.viewport.width() > 0.0
            && let Some(&key) = self.pending_tab_reveals.get(&(surface, tabs.node))
        {
            let offset = strip.ensure_tab_visible(key);
            if (offset - strip.scroll_offset).abs() > 0.01 {
                measured.reproject_into(header_logical, offset, self.direction, &mut strip);
            }
        }
        TabBar {
            strip,
            measured,
            labels,
            drawer: drawer.map(|dock| DrawerActions {
                side: dock.side,
                expanding: dock.can_expand(),
                physical_side: dock.physical_side,
                island: self
                    .dockspace
                    .edge_dock_mode(surface, dock.side)
                    .unwrap_or(dock.mode)
                    == dockspace::EdgeDockMode::Island,
            }),
            zoom,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tab_bar(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        bar: &TabBar,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let TabBar { strip, labels, .. } = bar;
        let header_rect = to_egui_rect(header_logical, avail);
        let painter = ui.painter_at(header_rect.intersect(ui.clip_rect()));
        let tokens = &style.theme.tabs;
        let metrics = &style.metrics;
        let (outer_radius, _, _) = self.container_style(surface, tabs.root, style);
        let radius = top_corners(ResolvedMetrics::radius(
            outer_radius,
            to_egui_rect(tabs.bounds, avail),
            metrics.border_width,
        ));
        // The solved header is already inset by the border. For a radius larger than
        // half the band height, keep the container's curve and clip it at the seam.
        let mut header_fill = header_rect;
        let max_radius = f32::from(radius.nw.max(radius.ne));
        if max_radius > 0.0 && header_rect.height() <= 2.0 * max_radius + 1.0 {
            header_fill.max.y = to_egui_rect(tabs.bounds, avail).max.y;
        }
        painter.rect_filled(header_fill, radius, tokens.bar_bg);
        painter.line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            egui::Stroke::new(metrics.border_width, tokens.bar_border),
        );
        let corners = egui::epaint::RoundedRect::new(header_fill, radius).corner_radius();
        let corner_clearance = |radius| if radius > 0.0 { radius + 1.0 } else { 0.0 };
        let straight_header = Rect::from_min_max(
            header_rect.min + Vec2::X * corner_clearance(corners.nw),
            header_rect.max - Vec2::X * corner_clearance(corners.ne),
        );
        let viewport_rect = to_egui_rect(strip.viewport, avail).intersect(ui.clip_rect());
        let effective_clip = self.last_layouts.get(&surface).and_then(|layout| {
            let owner = layout.visible_header_bounds(tabs.node)?;
            tab_header_clip(strip, avail, ui.clip_rect())?.intersect(owner)
        });
        let hit_test = |point| strip.hit_test_clipped(point, effective_clip?);
        let pointer_pos = ui.ctx().input(|input| input.pointer.hover_pos());
        let pointer_local = pointer_pos.map(|p| to_local_point(p, avail));
        let hover_hit = if occluded {
            None
        } else {
            pointer_pos
                .filter(|&pos| ui.clip_rect().contains(pos))
                .and(pointer_local)
                .and_then(hit_test)
        };

        let strip_painter = ui.painter_at(viewport_rect);
        let focused = self.node_has_focus(surface, tabs.node, ui);
        let (selected_bg, selected_text, selected_border, indicator) = if focused {
            (
                tokens.active_bg,
                tokens.active_ink,
                tokens.active_border,
                tokens.active_indicator,
            )
        } else {
            (
                tokens.unfocused_active_bg,
                tokens.unfocused_active_ink,
                tokens.unfocused_active_border,
                tokens.unfocused_indicator,
            )
        };
        let paint_indicator = |target: &egui::Painter, bounds: Rect, visible: Rect| {
            if !focused && !metrics.show_unfocused_tab_indicator {
                return;
            }
            let thickness = metrics.tab_indicator_thickness.min(bounds.height());
            let top = match metrics.tab_indicator_placement {
                TabIndicatorPlacement::None => return,
                TabIndicatorPlacement::Top => bounds.top(),
                TabIndicatorPlacement::Bottom => bounds.bottom() - thickness,
            };
            let inset = metrics.tab_indicator_inset_x;
            let rect = Rect::from_min_max(
                Pos2::new(bounds.left() + inset, top),
                Pos2::new(bounds.right() - inset, top + thickness),
            )
            .intersect(visible)
            .intersect(straight_header);
            if rect.is_positive() {
                let shape = egui::epaint::RectShape::filled(rect, CornerRadius::ZERO, indicator);
                if focused {
                    paint_keyboard_accent(target, shape);
                } else {
                    target.add(shape);
                }
            }
        };
        let strip_key = (surface, tabs.node);
        let pass = ui.ctx().cumulative_pass_nr();
        let previously_revealed = self
            .revealed_closes
            .remove(&strip_key)
            .filter(|&(_, revealed_pass)| pass == revealed_pass.saturating_add(1))
            .map(|(key, _)| key);
        let drag_source = self.dockspace.active_drag_source();
        let dwell = self
            .last_layouts
            .get(&surface)
            .and_then(|layout| layout.overlay.as_ref())
            .and_then(|overlay| overlay.hovered_tab_dwell)
            .filter(|indicator| indicator.tabs_node == tabs.node);
        for pair in strip.tabs.windows(2) {
            if pair[0].selected || pair[1].selected {
                continue;
            }
            let (first, second) = (pair[0].full_bounds, pair[1].full_bounds);
            let x = match strip.direction {
                LayoutDirection::Ltr => first.max().x().midpoint(second.x()),
                LayoutDirection::Rtl => first.x().midpoint(second.max().x()),
            };
            let center = Pos2::new(avail.min.x + x as f32, header_rect.center().y);
            let half = (header_rect.height() * 0.5 - metrics.tab_divider_inset_y).max(0.0);
            strip_painter.line_segment(
                [center - Vec2::Y * half, center + Vec2::Y * half],
                egui::Stroke::new(metrics.border_width, tokens.divider),
            );
        }
        for tab in &strip.tabs {
            let vis = to_egui_rect(tab.visible_bounds, avail);
            let dragging = matches!(drag_source,
                Some(DragSource::Tab { tabs: node, key }) if node == tabs.node && key == tab.key)
                || drag_source == Some(DragSource::Tabs(tabs.node));
            let opacity = if dragging {
                tokens.dragging_opacity
            } else {
                1.0
            };
            let mut tab_painter = strip_painter.clone();
            tab_painter.multiply_opacity(opacity);
            let hovered = matches!(
                hover_hit,
                Some(TabStripHit::TabBody(k) | TabStripHit::TabClose(k)) if k == tab.key
            );
            let bg = if tab.selected {
                selected_bg
            } else if hovered {
                tokens.hover_bg
            } else {
                tokens.inactive_bg
            };
            let full = to_egui_rect(tab.full_bounds, avail);
            let tab_radius = match metrics.tab_shape {
                TabShape::Flat => CornerRadius::ZERO,
                TabShape::TopRounded => {
                    top_corners(ResolvedMetrics::radius(metrics.tab_radius, full, 0.0))
                }
                TabShape::Pill => CornerRadius::same((full.width().min(full.height()) * 0.5) as u8),
            };
            let border = if tab.selected {
                egui::Stroke::new(metrics.border_width, selected_border)
            } else {
                egui::Stroke::NONE
            };
            if bg != Color32::TRANSPARENT || !border.is_empty() {
                let clip = vis.intersect(viewport_rect);
                let mut corners = tab_radius;
                if !straight_header.contains_rect(vis) {
                    if full.left() <= straight_header.left() {
                        corners.nw = corners.nw.max(radius.nw);
                    }
                    if full.right() >= straight_header.right() {
                        corners.ne = corners.ne.max(radius.ne);
                    }
                }
                tab_painter.with_clip_rect(clip).rect(
                    full,
                    corners,
                    bg,
                    border,
                    egui::StrokeKind::Inside,
                );
            }
            if tab.selected && metrics.tab_indicator_scope == TabIndicatorScope::ActiveTab {
                paint_indicator(&tab_painter, full, vis.intersect(viewport_rect));
            }
            let label = labels.get(&tab.key).map_or("", String::as_str);
            let color = if tab.selected {
                selected_text
            } else if hovered {
                tokens.hover_ink
            } else {
                tokens.inactive_ink
            };
            if let Some((painter, bounds)) = tab
                .leading_slot()
                .and_then(|slot| paint_slot(&tab_painter, slot, avail))
            {
                let icon = if tab.pinned {
                    ActionIcon::Pin
                } else {
                    ActionIcon::LayoutGrid
                };
                let icon_color = if tab.pinned && tab.selected && focused {
                    tokens.active_indicator
                } else {
                    color
                };
                paint_action_icon(&painter, bounds.center(), icon, icon_color);
            }
            let mut label_truncated = true;
            if let Some((text_painter, bounds)) = paint_slot(&tab_painter, tab.label_slot(), avail)
            {
                let (pos, align) = label_anchor(bounds, strip.direction);
                let label_rect = text_painter.text(
                    pos,
                    align,
                    label,
                    FontId::proportional(metrics.tab_font_size),
                    color,
                );
                label_truncated = !text_painter.clip_rect().contains_rect(label_rect);
            }
            let dirty = self.tab_is_dirty(tab.key, viewer);
            if dirty
                && let Some((painter, bounds)) = tab
                    .status_slot()
                    .and_then(|slot| paint_slot(&tab_painter, slot, avail))
            {
                painter.circle_filled(bounds.center(), 3.2, tokens.dirty_dot);
            }
            if let Some((tab_painter, close_rect)) = tab
                .close_slot()
                .or(tab.trailing_slot())
                .and_then(|slot| paint_slot(&tab_painter, slot, avail))
            {
                let can_close = close_visible(tab, effective_clip);
                let close_hovered = can_close
                    && matches!(hover_hit, Some(TabStripHit::TabClose(k)) if k == tab.key);
                if close_hovered {
                    tab_painter.rect_filled(
                        close_rect.shrink(3.0),
                        CornerRadius::same(3),
                        tokens.close_hover_bg,
                    );
                }
                let color = if close_hovered {
                    tokens.close_hover_ink
                } else {
                    tokens.close_ink
                };
                if dirty && tab.status_slot().is_none() && !(can_close && hovered) {
                    tab_painter.circle_filled(close_rect.center(), 3.2, tokens.dirty_dot);
                } else if can_close && (tab.selected || hovered) {
                    paint_action_icon(&tab_painter, close_rect.center(), ActionIcon::Close, color);
                    if hovered {
                        self.revealed_closes.insert(strip_key, (tab.key, pass));
                    }
                }
            }
            if let Some(indicator) =
                dwell.filter(|indicator| !tab.selected && indicator.tab == tab.key)
            {
                let width = vis.width() * indicator.progress.clamp(0.0, 1.0);
                let start = if strip.direction == LayoutDirection::Rtl {
                    vis.max.x - width
                } else {
                    vis.min.x
                };
                tab_painter.rect_filled(
                    Rect::from_min_size(Pos2::new(start, vis.max.y - 2.0), Vec2::new(width, 2.0)),
                    CornerRadius::ZERO,
                    style.theme.overlays.tab_dwell_bar,
                );
            }
            if hovered && !self.gesture.blocks_widgets() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                let tip = match tab.key {
                    TabKey::Item(item) => viewer.tab_tooltip(item),
                    TabKey::Layout(_) if label_truncated => Some(label.to_owned()),
                    TabKey::Layout(_) => None,
                };
                if hover_hit == Some(TabStripHit::TabBody(tab.key))
                    && let Some(tip) = tip
                {
                    ui.interact(
                        vis,
                        self.widget_id(("tab_tooltip", tabs.node, tab.key)),
                        Sense::hover(),
                    )
                    .on_hover_text(tip);
                }
            }
        }

        if tabs.selected.is_some() && metrics.tab_indicator_scope == TabIndicatorScope::TabBar {
            paint_indicator(&painter, header_rect, header_rect);
        }
        let arrows = match strip.direction {
            LayoutDirection::Ltr => (ActionIcon::ChevronLeft, ActionIcon::ChevronRight),
            LayoutDirection::Rtl => (ActionIcon::ChevronRight, ActionIcon::ChevronLeft),
        };
        let interactive =
            !occluded && allows_workspace_interaction(ui) && !self.gesture.blocks_widgets();
        // egui rectangles include their right edge. Use the strip's half-open hit
        // result so adjacent controls cannot both handle a boundary press.
        let pressed_hit = presented_press.map_or_else(
            || {
                pointer_press(ui.ctx(), PointerButton::Primary).map(|pos| {
                    (ui.clip_rect().contains(pos)
                        && ui.ctx().layer_id_at(pos) == Some(ui.layer_id()))
                    .then(|| hit_test(to_local_point(pos, avail)))
                    .flatten()
                })
            },
            |press| {
                Some(
                    press
                        .tab_hit
                        .filter(|(node, _)| *node == tabs.node)
                        .map(|(_, hit)| hit),
                )
            },
        );
        for (opt_rect, hit_kind, icon, label, enabled) in [
            (
                strip.scroll_backward,
                TabStripHit::ScrollBackward,
                arrows.0,
                style.labels.previous_tabs.as_str(),
                strip.can_scroll_backward,
            ),
            (
                strip.scroll_forward,
                TabStripHit::ScrollForward,
                arrows.1,
                style.labels.next_tabs.as_str(),
                strip.can_scroll_forward,
            ),
            (
                strip.overflow_menu,
                TabStripHit::OverflowMenu,
                ActionIcon::ChevronDown,
                style.labels.show_all_tabs.as_str(),
                true,
            ),
        ] {
            if let Some(btn_logical) = opt_rect {
                let r = to_egui_rect(btn_logical, avail);
                let id = self.widget_id(("strip_control", ui.layer_id(), tabs.node));
                if press_or_keyboard_button(
                    ui,
                    r,
                    id,
                    icon,
                    label,
                    interactive && enabled,
                    pressed_hit.map(|hit| hit == Some(hit_kind)),
                    style,
                ) {
                    match hit_kind {
                        TabStripHit::ScrollBackward | TabStripHit::ScrollForward => {
                            let delta = if hit_kind == TabStripHit::ScrollBackward {
                                -96.0
                            } else {
                                96.0
                            };
                            let next =
                                (strip.scroll_offset + delta).clamp(0.0, strip.max_scroll_offset);
                            self.tab_scroll_offsets.insert(tabs.node, next);
                        }
                        TabStripHit::OverflowMenu => {
                            self.toggle_overflow_menu(surface, tabs.node, btn_logical, ui.ctx());
                        }
                        _ => {}
                    }
                }
            }
        }

        // Render optional user trailing slot inside trailing space.
        let mut used_suffix = Rect::NOTHING;
        if let Some(trailing_logical) = strip.trailing_space {
            let trailing_rect = to_egui_rect(trailing_logical, avail);
            if trailing_rect.width() >= 20.0 {
                let mut trailing_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(self.widget_id(("tab_trailing", ui.layer_id(), tabs.node)))
                        .max_rect(trailing_rect)
                        .layout(match self.direction {
                            LayoutDirection::Ltr => Layout::left_to_right(egui::Align::Center),
                            LayoutDirection::Rtl => Layout::right_to_left(egui::Align::Center),
                        }),
                );
                trailing_ui.set_clip_rect(trailing_rect.intersect(ui.clip_rect()));
                viewer.tab_bar_trailing(&mut trailing_ui, surface, tabs.node);
                used_suffix = trailing_ui.min_rect().intersect(trailing_ui.clip_rect());
            }
        }
        if used_suffix.is_positive() {
            let local = to_local_point(used_suffix.min, avail);
            if let Ok(bounds) = LogicalRect::new(
                local.x(),
                local.y(),
                f64::from(used_suffix.width()),
                f64::from(used_suffix.height()),
            ) {
                self.used_tab_suffixes.insert(strip_key, bounds);
            }
        } else {
            self.used_tab_suffixes.remove(&strip_key);
        }

        for action in &strip.trailing_actions {
            let (icon, tooltip) = match action.id {
                HeaderActionId::CollapseDrawer => {
                    let drawer = bar.drawer.as_ref().unwrap();
                    (
                        ActionIcon::panel(drawer.physical_side, drawer.expanding),
                        if drawer.expanding {
                            style.labels.expand_drawer.as_str()
                        } else {
                            style.labels.collapse_drawer.as_str()
                        },
                    )
                }
                HeaderActionId::Pin => {
                    ActionIcon::drawer_mode(bar.drawer.as_ref().unwrap().island, &style.labels)
                }
                HeaderActionId::DockBack => {
                    (ActionIcon::DockBack, style.labels.dock_window.as_str())
                }
                HeaderActionId::Float => {
                    (ActionIcon::Float, style.labels.float_active_tab.as_str())
                }
                HeaderActionId::PopOut => {
                    (ActionIcon::PopOut, style.labels.pop_out_active_tab.as_str())
                }
                HeaderActionId::Zoom if bar.zoom == Some(ActionIcon::Unzoom) => {
                    (ActionIcon::Unzoom, style.labels.restore_container.as_str())
                }
                HeaderActionId::Zoom => (ActionIcon::Zoom, style.labels.zoom_container.as_str()),
                HeaderActionId::PaneMenu => {
                    (ActionIcon::Ellipsis, style.labels.panel_actions.as_str())
                }
                HeaderActionId::Close | HeaderActionId::TabList | HeaderActionId::Custom(_) => {
                    continue;
                }
            };
            let rect = to_egui_rect(action.bounds, avail);
            let id = self.widget_id(("tab_actions", ui.layer_id(), tabs.node, action.id));
            let hit = TabStripHit::Action(action.id);
            let pressed = pressed_hit.map(|pressed| pressed == Some(hit));
            if !press_or_keyboard_button(ui, rect, id, icon, tooltip, interactive, pressed, style) {
                continue;
            }
            match action.id {
                HeaderActionId::CollapseDrawer => {
                    let _ = self
                        .dockspace
                        .toggle_edge_dock(surface, bar.drawer.as_ref().unwrap().side);
                }
                HeaderActionId::Pin => {
                    let _ = self
                        .dockspace
                        .toggle_edge_dock_mode(surface, bar.drawer.as_ref().unwrap().side);
                }
                HeaderActionId::DockBack => {
                    let _ = self.dock_surface_back(surface);
                }
                HeaderActionId::Float | HeaderActionId::PopOut => {
                    if let Some(key) = tabs.selected {
                        let title = labels.get(&key).cloned().unwrap_or_default();
                        let source = tab_source(tabs.node, key);
                        if action.id == HeaderActionId::Float {
                            self.float_tab(surface, source, title);
                        } else {
                            let _ = self.dockspace.pop_out(source, None, Some(title));
                        }
                    }
                }
                HeaderActionId::Zoom => self.toggle_zoom(surface, tabs.node, icon),
                HeaderActionId::PaneMenu => {
                    if let Some(key) = tabs.selected {
                        self.toggle_panel_actions(surface, tabs.node, key, None, rect, ui.ctx());
                    }
                }
                HeaderActionId::Close | HeaderActionId::TabList | HeaderActionId::Custom(_) => {}
            }
            self.drain_core_outputs();
            return;
        }

        // Tab strip pointer interactions (wheel scroll, click, middle-click close, right-click menu, drag arm).
        let hit_at = |pos: Pos2| {
            (ui.is_enabled()
                && ui.clip_rect().contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
                && !(used_suffix.is_positive() && used_suffix.contains(pos)))
            .then(|| hit_test(to_local_point(pos, avail)))
            .flatten()
        };
        let hit_on_press = |pos| {
            presented_press.map_or_else(
                || hit_at(pos),
                |press| {
                    press
                        .tab_hit
                        .filter(|(node, _)| *node == tabs.node)
                        .map(|(_, hit)| hit)
                        .filter(|hit| match hit {
                            TabStripHit::TabBody(key) | TabStripHit::TabClose(key) => tabs
                                .members
                                .iter()
                                .any(|member| member.visible && member.key == *key),
                            _ => true,
                        })
                },
            )
        };
        // A middle click owns the tab it pressed, even if a spring moves the tab
        // away from the pointer before egui reports the click on release.
        if interactive {
            if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Middle)
                && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) =
                    hit_on_press(pos)
            {
                let target = TabClickTarget {
                    surface,
                    node: tabs.node,
                    key: Some(key),
                };
                self.middle_tab_press.press(
                    self.press_context(surface),
                    target,
                    Button::Middle,
                    sample(pos, ui.input(|i| i.time)),
                    Some(1),
                    false,
                );
            }
            if self
                .middle_tab_press
                .captured()
                .is_some_and(|p| p.surface == surface && p.node == tabs.node)
            {
                let context = self.press_context(surface);
                ui.input(|input| {
                    // Only consider travel between the captured down and its release.
                    let start = input
                        .events
                        .iter()
                        .rposition(|event| {
                            matches!(
                                event,
                                egui::Event::PointerButton {
                                    button: PointerButton::Middle,
                                    pressed: true,
                                    ..
                                }
                            )
                        })
                        .map_or(0, |index| index + 1);
                    for event in &input.events[start..] {
                        match event {
                            egui::Event::PointerMoved(pos) => {
                                self.middle_tab_press
                                    .motion(context, super::gestures::screen_point(*pos));
                            }
                            egui::Event::PointerButton {
                                button: PointerButton::Middle,
                                pressed: false,
                                ..
                            } => break,
                            _ => {}
                        }
                    }
                });
            }
            if let Some(pos) = pointer_click(ui.ctx(), PointerButton::Middle)
                && let Some(press) = self
                    .middle_tab_press
                    .captured()
                    .copied()
                    .filter(|p| p.surface == surface && p.node == tabs.node)
                && let Some(key) = press.key
                && tabs.members.iter().any(|m| m.visible && m.key == key)
                && self.dockspace.can_close_tab(tabs.node, key)
                && let PressOutcome::Middle(_) = self.middle_tab_press.release(
                    self.press_context(surface),
                    Some(&press),
                    Button::Middle,
                    sample(pos, ui.input(|i| i.time)),
                )
            {
                let _ = self.request_interactive_close(key.close_scope(), viewer);
                return;
            }
        }
        if !interactive {
            return;
        }

        if hover_hit.is_some_and(|hit| !matches!(hit, TabStripHit::Action(_)))
            && strip.max_scroll_offset > 0.0
        {
            let wheel_delta = ui.ctx().input(|i| {
                let d = i.smooth_scroll_delta;
                if d.x.abs() <= d.y.abs() {
                    d.y
                } else if strip.direction == LayoutDirection::Rtl {
                    -d.x
                } else {
                    d.x
                }
            });
            if wheel_delta.abs() > 0.1 {
                let next = (strip.scroll_offset - f64::from(wheel_delta))
                    .clamp(0.0, strip.max_scroll_offset);
                self.tab_scroll_offsets.insert(tabs.node, next);
            }
        }

        if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Primary)
            && let Some(hit) = hit_on_press(pos)
            && !matches!(
                hit,
                TabStripHit::ScrollBackward
                    | TabStripHit::ScrollForward
                    | TabStripHit::OverflowMenu
                    | TabStripHit::Action(_)
            )
        {
            self.dismiss_context_menu(ui.ctx());
            let time = ui.input(|input| input.time);
            let continues_body_click = |key| {
                self.tab_press
                    .last_release()
                    .is_some_and(|(click, release)| {
                        let released =
                            Pos2::new(release.point.x() as f32, release.point.y() as f32);
                        click.target
                            == (TabClickTarget {
                                surface,
                                node: tabs.node,
                                key: Some(key),
                            })
                            && click.reveal_offset.is_some_and(|offset| {
                                (offset - strip.scroll_offset).abs() <= 0.01
                                    && hit_at(released) == Some(TabStripHit::TabClose(key))
                            })
                            && ui.ctx().options(|options| {
                                let input = &options.input_options;
                                pos.distance(released) < input.max_click_dist
                                    && time - release.now.as_secs_f64()
                                        < input.max_double_click_delay
                            })
                    })
            };
            match hit {
                TabStripHit::TabClose(key)
                    if (previously_revealed == Some(key)
                        || (tabs.selected == Some(key) && !self.tab_is_dirty(key, viewer)))
                        && !continues_body_click(key)
                        && self.dockspace.can_close_tab(tabs.node, key) =>
                {
                    self.tab_press.cancel();
                    let _ = self.request_interactive_close(key.close_scope(), viewer);
                }
                TabStripHit::TabBody(key) | TabStripHit::TabClose(key) => {
                    let offset = strip.ensure_tab_visible(key);
                    self.capture_tab(
                        TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: Some(key),
                        },
                        pos,
                        time,
                        ((offset - strip.scroll_offset).abs() > 0.01).then_some(offset),
                    );
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.drain_core_outputs();
                    self.focus_tab(surface, tabs.node, key);
                    let title = labels.get(&key).cloned().unwrap_or_default();
                    self.arm_drag(surface, tab_source(tabs.node, key), pos, title);
                }
                TabStripHit::EmptySpace => {
                    self.capture_tab(
                        TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: None,
                        },
                        pos,
                        time,
                        None,
                    );
                    let title = tabs
                        .selected
                        .and_then(|key| labels.get(&key).cloned())
                        .unwrap_or_else(|| style.labels.tab_group.clone());
                    self.arm_drag(surface, DragSource::Tabs(tabs.node), pos, title);
                }
                _ => {}
            }
        } else if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Secondary)
            && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) = hit_on_press(pos)
        {
            self.open_context_menu(
                TabContextMenuState::new(surface, tabs.node, key, pos, Align2::LEFT_TOP),
                ui.ctx(),
            );
        }
    }

    fn capture_tab(
        &mut self,
        target: TabClickTarget,
        pos: Pos2,
        time: f64,
        reveal_offset: Option<f64>,
    ) {
        let context = self.press_context(target.surface);
        self.tab_press.sync(context);
        let repeated = self
            .tab_press
            .last_click()
            .is_some_and(|p| p.target == target);
        let press = TabPress {
            target,
            reveal_offset,
            repeated,
        };
        // egui supplies its native double-click verdict only at release.
        self.tab_press.press(
            context,
            press,
            Button::Primary,
            sample(pos, time),
            Some(1),
            false,
        );
    }

    pub(super) fn finish_tab_click(
        &mut self,
        solved: &SurfaceLayout,
        ctx: &Context,
        viewer: &impl PaneViewer,
    ) {
        let Some(pos) = pointer_click(ctx, PointerButton::Primary) else {
            return;
        };
        let Some(press) = self
            .tab_press
            .captured()
            .copied()
            .filter(|p| p.target.surface == solved.surface)
        else {
            if self
                .tab_press
                .last_click()
                .is_some_and(|p| p.target.surface == solved.surface)
            {
                self.tab_press.cancel();
            }
            return;
        };
        let target = press.target;
        // A spring or a selection reveal can move the strip before release. The click belongs
        // to the pressed tab if that tab still exists in this container.
        let Some(tabs) = solved.tabs(target.node).filter(|tabs| {
            target.key.is_none_or(|key| {
                tabs.members
                    .iter()
                    .any(|member| member.visible && member.key == key)
            })
        }) else {
            return;
        };
        let (time, double) = ctx.input(|i| {
            (
                i.time,
                i.pointer.button_double_clicked(PointerButton::Primary),
            )
        });
        if let PressOutcome::Click(click) = self.tab_press.release(
            self.press_context(solved.surface),
            Some(&press),
            Button::Primary,
            sample(pos, time),
        ) && click.repeated
            && double
            && let Some(action) =
                self.zoom_action(solved.surface, tabs, target.key.or(tabs.selected), viewer)
        {
            self.gesture = Gesture::Idle;
            if let (ActionIcon::Zoom, Some(key)) = (action, target.key) {
                let _ = self.dockspace.zoom_tab(solved.surface, tabs.node, key);
                self.drain_core_outputs();
            } else {
                self.toggle_zoom(solved.surface, tabs.node, action);
            }
        }
    }

    pub(super) fn tab_is_dirty(&self, key: TabKey, viewer: &impl PaneViewer) -> bool {
        match key {
            TabKey::Item(item) => viewer.is_dirty(item),
            TabKey::Layout(_) => self
                .dockspace
                .visit_scope_items(key.close_scope(), |item| {
                    if viewer.is_dirty(item) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                })
                .is_ok_and(|flow| flow.is_break()),
        }
    }

    pub(super) fn zoom_action(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        key: Option<TabKey>,
        viewer: &impl PaneViewer,
    ) -> Option<ActionIcon> {
        if self.dockspace.can_unzoom(surface) {
            Some(ActionIcon::Unzoom)
        } else {
            super::viewer_allows_zoom(
                &self.dockspace,
                surface,
                ZoomTarget::Node(tabs.node),
                key,
                viewer,
            )
            .then_some(ActionIcon::Zoom)
        }
    }

    pub(super) fn toggle_zoom(&mut self, surface: SurfaceId, node: NodeId, action: ActionIcon) {
        if action == ActionIcon::Unzoom {
            let _ = self.dockspace.unzoom(surface);
        } else {
            let _ = self.dockspace.zoom(surface, ZoomTarget::Node(node));
        }
        self.drain_core_outputs();
    }

    pub(super) fn float_tab(&mut self, surface: SurfaceId, source: DragSource, title: String) {
        let bounds = LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
        let _ = self
            .dockspace
            .float_source(source, surface, bounds, Some(title));
        self.drain_core_outputs();
    }

    pub(super) fn tab_label(
        tabs: &SolvedTabs,
        key: TabKey,
        viewer: &mut impl PaneViewer,
        style: &EguiDockStyle,
    ) -> String {
        match key {
            TabKey::Item(id) => viewer.title(id).text().to_owned(),
            TabKey::Layout(_) => tabs
                .members
                .iter()
                .find(|member| member.key == key)
                .and_then(|member| member.layout_title.clone())
                .unwrap_or_else(|| style.labels.layout.clone()),
        }
    }
}

pub(super) fn tab_header_clip(
    strip: &SolvedTabStrip,
    avail: Rect,
    clip: Rect,
) -> Option<LogicalRect> {
    let host = LogicalRect::from_min_max(
        to_local_point(clip.min, avail),
        to_local_point(clip.max, avail),
    )
    .ok()?;
    strip.header_bounds.intersect(host)
}

fn close_visible(tab: &dockspace_chrome::SolvedTabItem, clip: Option<LogicalRect>) -> bool {
    tab.close_slot()
        .is_some_and(|slot| clip.is_some_and(|clip| slot.is_center_visible_in(clip)))
}

pub(super) fn drawer_for_tabs<'a>(
    layout: &'a SurfaceLayout,
    tabs: &SolvedTabs,
) -> Option<&'a SolvedEdgeDock> {
    layout
        .edge_dock_for_root(tabs.root)
        .filter(|dock| dock.open)
}

pub(super) fn tab_source(tabs: NodeId, key: TabKey) -> DragSource {
    DragSource::Tab { tabs, key }
}
