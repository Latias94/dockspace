//! Tab strip measurement, rendering, scrolling, and pointer interaction.

use super::EguiDockWorkspace;
use super::close::tab_close_scope;
use super::focus::{allows_workspace_interaction, paint_keyboard_accent};
use super::gestures::{Gesture, pointer_click, pointer_press};
use super::menus::TabContextMenuState;
use super::paint::{
    ACTION_BUTTON_WIDTH, ActionIcon, action_button, paint_action_icon, press_or_keyboard_button,
    to_egui_rect, to_local_point, top_corners,
};
use super::surface::PresentedPress;
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    DockSide, DragSource, LayoutDirection, LogicalRect, NodeId, SolvedTabs, SurfaceId, SurfaceKind,
    SurfaceLayout, TabKey, ZoomTarget,
};
use dockspace_chrome::{SolvedTabStrip, TabStripHit};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Layout, PointerButton, Pos2, Rect,
    Sense, Ui, UiBuilder, Vec2,
};
use std::collections::BTreeMap;

const LAYOUT_ICON_WIDTH: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TabClickTarget {
    pub(super) surface: SurfaceId,
    node: NodeId,
    key: Option<TabKey>,
}

pub(super) struct TabPress {
    pub(super) target: TabClickTarget,
    reveal_offset: Option<f64>,
}

pub(super) struct TabClick {
    press: TabPress,
    pos: Pos2,
    time: f64,
}

pub(super) struct TabBar {
    pub(super) strip: SolvedTabStrip,
    labels: BTreeMap<TabKey, String>,
    actions: TabBarActions,
}

#[derive(Clone, Copy)]
struct TabBarActions {
    collapse: Option<(DockSide, DockSide)>,
    dock_back: bool,
    float: bool,
    pop_out: bool,
    zoom: Option<ActionIcon>,
    menu: bool,
}

impl TabBarActions {
    fn width(self) -> f64 {
        let count = usize::from(self.collapse.is_some())
            + usize::from(self.dock_back)
            + usize::from(self.float)
            + usize::from(self.pop_out)
            + usize::from(self.zoom.is_some())
            + usize::from(self.menu);
        count as f64 * f64::from(ACTION_BUTTON_WIDTH)
    }

    fn fit(mut self, header: LogicalRect) -> Self {
        let room = (header.width() - 40.0).max(f64::from(ACTION_BUTTON_WIDTH));
        if self.width() > room {
            self.pop_out = false;
        }
        if self.width() > room {
            self.float = false;
        }
        if self.width() > room {
            self.zoom = None;
        }
        if self.width() > room {
            self.dock_back = false;
        }
        if self.width() > room {
            self.collapse = None;
        }
        self.menu &= header.width() >= f64::from(ACTION_BUTTON_WIDTH);
        self
    }
}

impl EguiDockWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_tab_bar(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        collapsible_edge: Option<(DockSide, DockSide)>,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> TabBar {
        let policy = self.dockspace.policy();
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let floating = self.dockspace.floating_id_for_root(surface, tabs.root);
        let source = tabs.selected.map(|key| tab_source(tabs.node, key));
        let actions = TabBarActions {
            collapse: collapsible_edge.filter(|_| !policy.locked),
            dock_back: is_pop_out_surface
                && floating.is_none()
                && self.dockspace.can_dock_back(surface).is_ok(),
            float: style.show_inline_float_buttons
                && floating.is_none()
                && source.is_some_and(|source| self.dockspace.can_float(source).is_ok()),
            pop_out: style.show_inline_float_buttons
                && floating.is_none()
                && source.is_some_and(|source| self.can_pop_out_from(surface, source)),
            zoom: self.zoom_action(surface, tabs, tabs.selected, viewer),
            menu: tabs.selected.is_some(),
        }
        .fit(header_logical);
        let action_w = actions.width();
        let strip_logical = if action_w > 0.0 {
            match self.direction {
                LayoutDirection::Ltr => LogicalRect::new(
                    header_logical.x(),
                    header_logical.y(),
                    header_logical.width() - action_w,
                    header_logical.height(),
                )
                .unwrap_or(header_logical),
                LayoutDirection::Rtl => LogicalRect::new(
                    header_logical.x() + action_w,
                    header_logical.y(),
                    header_logical.width() - action_w,
                    header_logical.height(),
                )
                .unwrap_or(header_logical),
            }
        } else {
            header_logical
        };

        let font_id = FontId::proportional(13.0);
        let mut labels: BTreeMap<TabKey, String> = BTreeMap::new();
        for member in tabs.members.iter().filter(|member| member.visible) {
            let text = match member.key {
                TabKey::Item(id) => viewer.title(id).text().to_owned(),
                TabKey::Layout(_) => member
                    .layout_title
                    .clone()
                    .unwrap_or_else(|| "Layout".to_owned()),
            };
            labels.insert(member.key, text);
        }

        let scroll_offset = self
            .tab_scroll_offsets
            .get(&tabs.node)
            .copied()
            .unwrap_or(0.0);
        let solve_strip = |offset| {
            SolvedTabStrip::solve(
                strip_logical,
                &tabs.members,
                offset,
                self.direction,
                style.tab_strip,
                |m| self.can_close_scope(tab_close_scope(m.key), viewer),
                |m| {
                    let text = labels.get(&m.key).map_or("", String::as_str);
                    let w = ui.fonts_mut(|f| {
                        f.layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE)
                            .size()
                            .x
                    });
                    f64::from(
                        w + if matches!(m.key, TabKey::Layout(_)) {
                            LAYOUT_ICON_WIDTH
                        } else {
                            0.0
                        },
                    )
                },
            )
        };
        let mut strip = solve_strip(scroll_offset);
        if let Some(&key) = self.pending_tab_reveals.get(&(surface, tabs.node)) {
            let offset = strip.ensure_tab_visible(key);
            if (offset - strip.scroll_offset).abs() > 0.01 {
                strip = solve_strip(offset);
            }
        }
        TabBar {
            strip,
            labels,
            actions,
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
        let TabBar {
            strip,
            labels,
            actions,
        } = bar;
        let header_rect = to_egui_rect(header_logical, avail);
        let painter = ui.painter_at(header_rect.intersect(ui.clip_rect()));
        let radius = if tabs.is_floating {
            CornerRadius::ZERO
        } else {
            top_corners(style.container_corner_radius)
        };
        // The solved header is already inset by the border. For a radius larger than
        // half the band height, keep the container's curve and clip it at the seam.
        let mut header_fill = header_rect;
        let max_radius = f32::from(radius.nw.max(radius.ne));
        if max_radius > 0.0 && header_rect.height() <= 2.0 * max_radius + 1.0 {
            header_fill.max.y = to_egui_rect(tabs.bounds, avail).max.y;
        }
        painter.rect_filled(header_fill, radius, style.tab_bar_bg);
        painter.line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            style.border_stroke(),
        );
        let corners = egui::epaint::RoundedRect::new(header_fill, radius).corner_radius();
        let corner_clearance = |radius| if radius > 0.0 { radius + 1.0 } else { 0.0 };
        let straight_header = Rect::from_min_max(
            header_rect.min + Vec2::X * corner_clearance(corners.nw),
            header_rect.max - Vec2::X * corner_clearance(corners.ne),
        );
        let pointer_pos = ui.ctx().input(|input| input.pointer.hover_pos());
        let pointer_local = pointer_pos.map(|p| to_local_point(p, avail));
        let hover_hit = if occluded {
            None
        } else {
            pointer_pos
                .filter(|&pos| ui.clip_rect().contains(pos))
                .and(pointer_local)
                .and_then(|pt| strip.hit_test(pt))
        };

        let viewport_rect = to_egui_rect(strip.viewport, avail).intersect(ui.clip_rect());
        let strip_painter = ui.painter_at(viewport_rect);
        let focused = self.node_has_focus(surface, tabs.node, ui);
        let (selected_bg, selected_text) = style.selected_tab_colors(focused);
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
            let half = (header_rect.height() * 0.24).min(8.0);
            strip_painter.line_segment(
                [center - Vec2::Y * half, center + Vec2::Y * half],
                style.border_stroke(),
            );
        }
        for tab in &strip.tabs {
            let vis = to_egui_rect(tab.visible_bounds, avail);
            let dragging = matches!(drag_source,
                Some(DragSource::Tab { tabs: node, key }) if node == tabs.node && key == tab.key)
                || drag_source == Some(DragSource::Tabs(tabs.node));
            let opacity = if dragging { 0.42 } else { 1.0 };
            let mut tab_painter = strip_painter.clone();
            tab_painter.multiply_opacity(opacity);
            let hovered = matches!(
                hover_hit,
                Some(TabStripHit::TabBody(k) | TabStripHit::TabClose(k)) if k == tab.key
            );
            let bg = if tab.selected {
                selected_bg
            } else if hovered {
                style.tab_hover_bg
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                if straight_header.contains_rect(vis) {
                    tab_painter.rect_filled(vis, CornerRadius::same(3), bg);
                } else {
                    // Tabs at the ends of the strip share the header's rounded silhouette.
                    tab_painter
                        .with_clip_rect(vis.intersect(header_rect))
                        .rect_filled(header_fill, radius, bg);
                }
            }
            if tab.selected && focused {
                let accent_rect = Rect::from_min_max(
                    vis.min,
                    Pos2::new(vis.max.x, (vis.min.y + 2.0).min(vis.max.y)),
                )
                .intersect(straight_header);
                if accent_rect.is_positive() {
                    paint_keyboard_accent(
                        &tab_painter,
                        egui::epaint::RectShape::filled(
                            accent_rect,
                            CornerRadius::ZERO,
                            style.accent,
                        ),
                    );
                }
            }

            let text_clip = to_egui_rect(tab.text_bounds, avail).intersect(viewport_rect);
            let text_origin = to_egui_rect(tab.text_layout_bounds, avail);
            let label = labels.get(&tab.key).map_or("", String::as_str);
            let mut label_truncated = true;
            if text_clip.width() > 1.0 {
                let text_painter = tab_painter.with_clip_rect(text_clip);
                let color = if tab.selected {
                    selected_text
                } else {
                    style.text_inactive
                };
                let mut label_x = text_origin.min.x;
                if matches!(tab.key, TabKey::Layout(_)) {
                    paint_action_icon(
                        &text_painter,
                        Pos2::new(label_x + 5.0, text_origin.center().y),
                        ActionIcon::LayoutGrid,
                        color,
                    );
                    label_x += LAYOUT_ICON_WIDTH;
                }
                let label_rect = text_painter.text(
                    Pos2::new(label_x, text_origin.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(13.0),
                    color,
                );
                label_truncated = !text_clip.contains_rect(label_rect);
            }

            if let Some(slot) = tab.close_bounds.or(tab.trailing_slot_bounds) {
                let close_rect = to_egui_rect(slot, avail);
                let can_close = tab.close_bounds.is_some();
                let close_hovered = can_close
                    && matches!(hover_hit, Some(TabStripHit::TabClose(k)) if k == tab.key);
                if close_hovered {
                    tab_painter.rect_filled(
                        close_rect.shrink(3.0),
                        CornerRadius::same(3),
                        style.tab_hover_bg,
                    );
                }
                let color = if close_hovered {
                    style.text_active
                } else {
                    style.text_inactive
                };
                if self.tab_is_dirty(tab.key, viewer) {
                    let morph = ui.ctx().animate_bool_with_time(
                        self.widget_id(("dirty_close", tabs.node, tab.key)),
                        can_close && hovered,
                        ui.style().animation_time.min(0.12),
                    );
                    if morph < 1.0 {
                        tab_painter.circle_filled(
                            close_rect.center(),
                            3.2 - 1.6 * morph,
                            style.dirty_indicator_color.gamma_multiply(1.0 - morph),
                        );
                    }
                    if morph > 0.0 {
                        paint_action_icon(
                            &tab_painter,
                            close_rect.center(),
                            ActionIcon::Close,
                            color.gamma_multiply(morph),
                        );
                    }
                    if can_close && hovered && morph >= 0.5 {
                        self.revealed_closes.insert(strip_key, (tab.key, pass));
                    }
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
                    style.accent,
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

        let arrows = match strip.direction {
            LayoutDirection::Ltr => (ActionIcon::ChevronLeft, ActionIcon::ChevronRight),
            LayoutDirection::Rtl => (ActionIcon::ChevronRight, ActionIcon::ChevronLeft),
        };
        let interactive = allows_workspace_interaction(ui) && !self.gesture.blocks_widgets();
        for (opt_rect, hit_kind, icon, label, enabled) in [
            (
                strip.scroll_backward,
                TabStripHit::ScrollBackward,
                arrows.0,
                "Scroll to previous tabs",
                strip.can_scroll_backward,
            ),
            (
                strip.scroll_forward,
                TabStripHit::ScrollForward,
                arrows.1,
                "Scroll to next tabs",
                strip.can_scroll_forward,
            ),
            (
                strip.overflow_menu,
                TabStripHit::OverflowMenu,
                ActionIcon::ChevronDown,
                "Show all tabs",
                true,
            ),
        ] {
            if let Some(btn_logical) = opt_rect {
                let r = to_egui_rect(btn_logical, avail);
                let id = self.widget_id(("strip_control", surface, tabs.node, tabs.is_floating));
                if press_or_keyboard_button(
                    ui,
                    r,
                    id,
                    icon,
                    label,
                    interactive && enabled,
                    presented_press.map(|press| press.tab_hit == Some((tabs.node, hit_kind))),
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
                        .id_salt(self.widget_id(("tab_trailing", tabs.node)))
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

        let action_w = actions.width() as f32;
        if action_w > 0.0 {
            let actions_id = self.widget_id(("tab_actions", surface, tabs.node, tabs.is_floating));
            let mut cursor_x = match self.direction {
                LayoutDirection::Ltr => header_rect.max.x - action_w,
                LayoutDirection::Rtl => header_rect.min.x + action_w,
            };
            let mut next_btn = |icon: ActionIcon, tooltip: &str| -> Option<Rect> {
                let x = match strip.direction {
                    LayoutDirection::Ltr => {
                        cursor_x += ACTION_BUTTON_WIDTH;
                        cursor_x - ACTION_BUTTON_WIDTH
                    }
                    LayoutDirection::Rtl => {
                        cursor_x -= ACTION_BUTTON_WIDTH;
                        cursor_x
                    }
                };
                let rect = Rect::from_min_size(
                    Pos2::new(x, header_rect.min.y),
                    Vec2::new(ACTION_BUTTON_WIDTH, header_rect.height()),
                );
                let activated = if icon == ActionIcon::Ellipsis {
                    press_or_keyboard_button(
                        ui,
                        rect,
                        actions_id,
                        icon,
                        tooltip,
                        interactive,
                        presented_press.map(|press| press.panel_menu == Some(tabs.node)),
                        style,
                    )
                } else {
                    action_button(ui, rect, actions_id, icon, tooltip, interactive, style)
                };
                activated.then_some(rect)
            };

            if let Some((logical_side, physical_side)) = actions.collapse
                && next_btn(ActionIcon::panel(physical_side, false), "Collapse drawer").is_some()
            {
                let _ = self.dockspace.toggle_edge_dock(surface, logical_side);
                self.drain_core_outputs();
            }
            if actions.dock_back
                && next_btn(ActionIcon::DockBack, "Dock window back into main workspace").is_some()
            {
                let _ = self.dock_surface_back(surface);
            }
            if actions.float
                && next_btn(ActionIcon::Float, "Float active tab in window").is_some()
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                self.float_tab(surface, tab_source(tabs.node, key), title);
            }
            if actions.pop_out
                && next_btn(ActionIcon::PopOut, "Pop out active tab to OS window").is_some()
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                let _ = self
                    .dockspace
                    .pop_out(tab_source(tabs.node, key), None, Some(title));
                self.drain_core_outputs();
            }
            if let Some(icon) = actions.zoom
                && next_btn(
                    icon,
                    if icon == ActionIcon::Unzoom {
                        "Restore container"
                    } else {
                        "Zoom container"
                    },
                )
                .is_some()
            {
                self.toggle_zoom(surface, tabs.node, icon);
            }
            if actions.menu
                && let Some(rect) = next_btn(ActionIcon::Ellipsis, "Panel actions")
                && let Some(key) = tabs.selected
            {
                self.toggle_panel_actions(surface, tabs.node, key, None, rect, ui.ctx());
            }
        }

        // Tab strip pointer interactions (wheel scroll, click, middle-click close, right-click menu, drag arm).
        let hit_at = |pos: Pos2| {
            (ui.is_enabled()
                && ui.clip_rect().contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
                && !(used_suffix.is_positive() && used_suffix.contains(pos)))
            .then(|| strip.hit_test(to_local_point(pos, avail)))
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
            if !occluded
                && let Some(pos) = pointer_press(ui.ctx(), PointerButton::Middle)
                && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) =
                    hit_on_press(pos)
            {
                self.middle_tab_press = Some(TabClickTarget {
                    surface,
                    node: tabs.node,
                    key: Some(key),
                });
            }
            if pointer_click(ui.ctx(), PointerButton::Middle).is_some()
                && let Some(press) = self
                    .middle_tab_press
                    .take_if(|press| press.surface == surface && press.node == tabs.node)
                && let Some(key) = press.key
                && self
                    .dockspace
                    .tabs_members(tabs.node)
                    .is_some_and(|members| {
                        members
                            .iter()
                            .any(|member| member.visible && member.key == key)
                    })
            {
                let _ = self.request_close(tab_close_scope(key), viewer);
                return;
            }
        }
        if occluded || !interactive {
            return;
        }

        if hover_hit.is_some() && strip.max_scroll_offset > 0.0 {
            let wheel_delta = ui.ctx().input(|i| {
                let d = i.smooth_scroll_delta;
                if d.x.abs() > d.y.abs() { d.x } else { d.y }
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
            )
        {
            self.dismiss_context_menu(ui.ctx());
            let time = ui.input(|input| input.time);
            let continues_body_click = |key| {
                self.last_tab_click.as_ref().is_some_and(|click| {
                    click.press.target
                        == (TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: Some(key),
                        })
                        && click.press.reveal_offset.is_some_and(|offset| {
                            (offset - strip.scroll_offset).abs() <= 0.01
                                && hit_at(click.pos) == Some(TabStripHit::TabClose(key))
                        })
                        && ui.ctx().options(|options| {
                            let input = &options.input_options;
                            pos.distance(click.pos) < input.max_click_dist
                                && time - click.time < input.max_double_click_delay
                        })
                })
            };
            match hit {
                TabStripHit::TabClose(key)
                    if (previously_revealed == Some(key)
                        || (tabs.selected == Some(key) && !self.tab_is_dirty(key, viewer)))
                        && !continues_body_click(key) =>
                {
                    self.tab_press = None;
                    self.last_tab_click = None;
                    let _ = self.request_close(tab_close_scope(key), viewer);
                }
                TabStripHit::TabBody(key) | TabStripHit::TabClose(key) => {
                    let offset = strip.ensure_tab_visible(key);
                    self.tab_press = Some(TabPress {
                        target: TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: Some(key),
                        },
                        reveal_offset: ((offset - strip.scroll_offset).abs() > 0.01)
                            .then_some(offset),
                    });
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.drain_core_outputs();
                    self.focus_tab(surface, tabs.node, key);
                    let title = labels.get(&key).cloned().unwrap_or_default();
                    self.arm_drag(surface, tab_source(tabs.node, key), pos, title);
                }
                TabStripHit::EmptySpace => {
                    self.tab_press = Some(TabPress {
                        target: TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: None,
                        },
                        reveal_offset: None,
                    });
                    let title = tabs
                        .selected
                        .and_then(|key| labels.get(&key).cloned())
                        .unwrap_or_else(|| "Tab Group".to_owned());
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
            .take_if(|press| press.target.surface == solved.surface)
        else {
            self.last_tab_click
                .take_if(|click| click.press.target.surface == solved.surface);
            return;
        };
        let target = press.target;
        // A spring or a selection reveal can move the strip before release. The click belongs
        // to the pressed tab if that tab still exists in this container.
        let Some(tabs) = solved.all_tabs().find(|tabs| {
            tabs.node == target.node
                && target.key.is_none_or(|key| {
                    tabs.members
                        .iter()
                        .any(|member| member.visible && member.key == key)
                })
        }) else {
            return;
        };
        let (time, double) = ctx.input(|input| {
            (
                input.time,
                input.pointer.button_double_clicked(PointerButton::Primary),
            )
        });
        let repeated = self
            .last_tab_click
            .replace(TabClick { press, pos, time })
            .is_some_and(|click| click.press.target == target)
            && double;
        if repeated
            && let Some(action) =
                self.zoom_action(solved.surface, tabs, target.key.or(tabs.selected), viewer)
        {
            self.gesture = Gesture::Idle;
            self.toggle_zoom(solved.surface, tabs.node, action);
        }
    }

    pub(super) fn tab_is_dirty(&self, key: TabKey, viewer: &impl PaneViewer) -> bool {
        match key {
            TabKey::Item(item) => viewer.is_dirty(item),
            TabKey::Layout(node) => self
                .dockspace
                .items_in_node(node)
                .into_iter()
                .any(|item| viewer.is_dirty(item)),
        }
    }

    pub(super) fn zoom_action(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        key: Option<TabKey>,
        viewer: &impl PaneViewer,
    ) -> Option<ActionIcon> {
        let is_target = match self.dockspace.zoomed(surface) {
            Some(ZoomTarget::Node(node)) => node == tabs.node,
            Some(ZoomTarget::Root(root)) => root == tabs.root,
            Some(ZoomTarget::Item(item)) => key == Some(TabKey::Item(item)),
            None => false,
        };
        if is_target {
            Some(ActionIcon::Unzoom)
        } else {
            (key.and_then(TabKey::item)
                .is_none_or(|id| viewer.zoomable(id))
                && self
                    .dockspace
                    .can_zoom(surface, ZoomTarget::Node(tabs.node))
                    .is_ok())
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
    ) -> String {
        match key {
            TabKey::Item(id) => viewer.title(id).text().to_owned(),
            TabKey::Layout(_) => tabs
                .members
                .iter()
                .find(|member| member.key == key)
                .and_then(|member| member.layout_title.clone())
                .unwrap_or_else(|| "Layout".to_owned()),
        }
    }
}

pub(super) fn collapsible_drawer(
    layout: &SurfaceLayout,
    tabs: &SolvedTabs,
) -> Option<(DockSide, DockSide)> {
    layout
        .edge_docks
        .iter()
        .find(|dock| dock.root == tabs.root && dock.open && dock.collapsible)
        .map(|dock| (dock.side, dock.physical_side))
}

pub(super) fn tab_source(tabs: NodeId, key: TabKey) -> DragSource {
    DragSource::Tab { tabs, key }
}
